//! The 250 Hz loop wiring the wheel (or the fake wheel), the shifter, the gearbox hook, the virtual pad and
//! the force feedback. Runs on its own thread; the DirectInput `Wheel` is created and used only here.

use std::path::Path;
use std::time::{Duration, Instant};

use game_gta6_xbox_1021 as game;
use wheel_core::dinput::{Wheel, HWND as DiHwnd};
use wheel_core::settings::{Settings, Watcher};
use wheel_core::shaping::{to_input, to_pad};
use wheel_core::shifter::Shifter;
use wheel_core::pedals;
use wheel_core::types::{GearCommand, GearMode, PadOut};
use wheel_core::{ffb, log};
use windows_sys::Win32::Foundation::HWND;

use crate::fakewheel::{self, FakeWheel};
use crate::xinput_hook::{CallNews, CallWatch};
use crate::{probe, window, xinput_hook};

const TICK: Duration = Duration::from_millis(4);
const HOOK_CHECK: Duration = Duration::from_secs(2);
const WINDOW_SEARCH: Duration = Duration::from_secs(1);
/// How often the finder says why no gearbox is acquired yet while driving.
const FINDER_LOG: Duration = Duration::from_secs(3);
/// How long a refused gear change keeps shaking the wheel.
const REFUSED_SHAKE: Duration = Duration::from_millis(150);
/// The pad slot the fake wheel reads (and hides from the game while driving).
const FAKE_SLOT: u32 = 0;

/// The game window, looked for at most once a second while missing.
struct GameWindow {
    hwnd: Option<HWND>,
    next_search: Instant,
}

impl GameWindow {
    fn get(&mut self) -> Option<HWND> {
        if let Some(h) = self.hwnd {
            if window::exists(h) {
                return Some(h);
            }
            self.hwnd = None;
            log::line("game window gone");
        }
        let now = Instant::now();
        if now >= self.next_search {
            self.next_search = now + WINDOW_SEARCH;
            self.hwnd = window::game_window();
            if let Some(h) = self.hwnd {
                log::line(format!("game window found ({:#x})", h as usize));
            }
        }
        self.hwnd
    }
}

/// Where the speed the pedals are routed by comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpeedSource {
    /// The vehicle's entity matrix (signed).
    Matrix,
    /// The gearbox's revs estimate (unsigned, the gear gives the direction).
    Gearbox,
}

/// A pedal (0..1) as a trigger byte.
fn trigger(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The settings the wheel code runs with: the user's, or the fake wheel's overlay on them.
fn active(s: &Settings) -> Settings {
    if s.fake_wheel {
        fakewheel::settings(s)
    } else {
        s.clone()
    }
}

fn log_mode(s: &Settings) {
    if s.fake_wheel {
        log::line(format!(
            "mode: fake wheel (pad slot {FAKE_SLOT} + keyboard; the pad is hidden from the game only while driving)"
        ));
    } else {
        log::line("mode: DirectInput wheel");
    }
}

/// VODKA reads host pads through `SDL3.dll` when it loads (from the folder `LARP_SDL_PATH` names, else beside
/// `vodka.exe`) and only falls back to XInput, the import we hook, when it does not. Unless `keep_sdl`, point
/// `LARP_SDL_PATH` at an empty folder of ours so SDL3 fails to load and VODKA uses XInput.
fn force_xinput(dir: &Path, keep_sdl: bool) {
    let old = std::env::var_os("LARP_SDL_PATH").filter(|v| !v.is_empty());
    if keep_sdl {
        log::line(format!(
            "input: keep_sdl = 1: VODKA keeps its SDL3 pads (LARP_SDL_PATH {}); the wheel's virtual pad and hidden slot do not reach the game",
            old.as_ref().map_or("not set".to_owned(), |o| format!("= {}", o.to_string_lossy()))
        ));
        return;
    }
    let folder = dir.join("gta6_wheel_nosdl");
    if let Err(e) = std::fs::create_dir_all(&folder) {
        // No folder, no SDL3.dll in it either: the override still works.
        log::line(format!("input: cannot create {} ({e})", folder.display()));
    }
    if let Some(old) = &old {
        log::line(format!("input: LARP_SDL_PATH was {}, overridden (set keep_sdl = 1 to keep it)", old.to_string_lossy()));
    }
    std::env::set_var("LARP_SDL_PATH", &folder);
    log::line(format!(
        "input: VODKA pads forced onto XInput (LARP_SDL_PATH -> {}); DualShock/DualSense support is off while this mod runs",
        folder.display()
    ));
}

/// Runs forever. `dir` is the DLL's folder (ini and log live there).
pub fn run(dir: &Path) {
    log::init(&dir.join("gta6_wheel.log"));
    log::line(format!("gta6_wheel {} started from {}", env!("CARGO_PKG_VERSION"), dir.display()));
    let (mut watcher, mut user) = Watcher::new(dir.join("gta6_wheel.ini"));
    // First, before VODKA starts its input hub (at the title's GameInputCreate, seconds later).
    force_xinput(dir, user.keep_sdl);
    if user.probe_env {
        let path = dir.join("gta6_wheel_probe.log");
        log::line(format!("probe_env = 1: environment probe logging to {}", path.display()));
        if let Err(e) = std::thread::Builder::new().name("gta6_wheel probe".into()).spawn(move || probe::run(&path)) {
            log::line(format!("probe thread not started: {e}"));
        }
    }
    let installer = std::thread::Builder::new().name("gta6_wheel gearbox".into()).spawn(|| {
        // SAFETY: called once, from this dedicated thread, as `install` requires.
        let _ = unsafe { game::install() };
    });
    if let Err(e) = installer {
        log::line(format!("gearbox install thread not started: {e}"));
    }
    xinput_hook::reserve_slot(user.fake_wheel.then_some(FAKE_SLOT));
    let hooked = match xinput_hook::install() {
        Ok(()) => true,
        Err(e) => {
            log::line(format!("xinput not hooked: {e} (the wheel cannot reach the game as a pad)"));
            false
        }
    };

    log_mode(&user);
    let mut s = active(&user);
    let mut shifter = Shifter::new(s.default_mode);
    let mut wheel = Wheel::new();
    let mut fake = FakeWheel::new();
    let mut win = GameWindow { hwnd: None, next_search: Instant::now() };
    let mut was_focused = false;
    let mut was_in_car = false;
    let mut was_seat = None;
    let mut had_input = false;
    let mut was_routing: Option<SpeedSource> = None;
    let mut refused_until: Option<Instant> = None;
    let mut next_check = Instant::now() + HOOK_CHECK;
    let mut next_finder_log = Instant::now() + FINDER_LOG;
    let mut calls = CallWatch::default();
    let mut next_tick = Instant::now();

    loop {
        if let Some(n) = watcher.poll() {
            if n.fake_wheel != user.fake_wheel {
                log_mode(&n);
                xinput_hook::reserve_slot(n.fake_wheel.then_some(FAKE_SLOT));
                if n.fake_wheel {
                    wheel.release();
                } else {
                    xinput_hook::hide_slot(None);
                }
            }
            if n.default_mode != user.default_mode {
                shifter = Shifter::new(n.default_mode);
                log::line(format!("gear mode: {:?} (default_mode changed)", n.default_mode));
            }
            user = n;
            s = active(&user);
        }

        let hwnd = win.get();
        let focused = hwnd.is_some_and(window::focused);
        if focused != was_focused {
            was_focused = focused;
            log::line(if focused { "game window focused" } else { "game window not focused" });
        }

        // The player's seat (memory reads, published by the game crate's poller): the wheel drives only while the
        // player is the seated driver of a car or a quad, gearbox found or not (electric cars too).
        let seat = game::player_vehicle();
        let seat_key = seat.map(|v| (v.ptr, v.kind, v.driver));
        if seat_key != was_seat {
            was_seat = seat_key;
            match seat {
                Some(v) => log::line(format!(
                    "player in vehicle: {:?} ({})",
                    v.kind,
                    if v.driver { "driver" } else { "passenger" }
                )),
                None => log::line("player on foot"),
            }
        }
        let in_car = seat.is_some_and(|v| v.wheel());
        if in_car != was_in_car {
            was_in_car = in_car;
            log::line(if in_car { "wheel active (driving)" } else { "wheel idle (not driving a car)" });
        }
        fake.set_in_car(in_car);

        let raw = if user.fake_wheel {
            Some(fake.read(FAKE_SLOT, focused, user.fake_mode_key))
        } else {
            wheel.poll(&user, hwnd.map(DiHwnd), focused)
        };
        if raw.is_some() != had_input {
            had_input = raw.is_some();
            log::line(if had_input { "wheel input: on" } else { "wheel input: off (no wheel or not focused)" });
        }

        // The acquired gearbox's state (only while driving that car).
        let car = game::player_car();
        // Driving with no gearbox acquired yet: why, every 3 s (stops once acquired).
        if in_car && car.is_none() {
            let now = Instant::now();
            if now >= next_finder_log {
                next_finder_log = now + FINDER_LOG;
                if let Some(line) = game::finder_diagnostic() {
                    log::line(line);
                }
            }
        } else {
            next_finder_log = Instant::now() + FINDER_LOG;
        }

        let pad = match raw {
            Some(raw) => {
                let input = to_input(&raw, &s);
                let out = shifter.update(&input, &s);
                if out.mode_changed {
                    log::line(format!("gear mode: {:?}", out.mode));
                }
                let command = if user.fake_wheel { fake.gear_command(out.command) } else { out.command };
                // The pedals routed by gear (manual modes, gearbox acquired; see wheel_core::pedals).
                let gear = pedals::pedal_gear(command, car.map(|c| c.gear), car.and_then(|c| c.seq_held));
                let (speed, source) = match (game::vehicle_speed_kmh(), car) {
                    (Some(v), _) => (v, SpeedSource::Matrix),
                    (None, Some(c)) => (
                        pedals::fallback_speed_kmh(gear.unwrap_or(c.gear), c.speed_fraction, c.idle_fraction),
                        SpeedSource::Gearbox,
                    ),
                    (None, None) => (0.0, SpeedSource::Gearbox),
                };
                let routing = (in_car && gear.is_some() && out.mode != GearMode::Automatic).then_some(source);
                if routing != was_routing {
                    was_routing = routing;
                    log::line(match routing {
                        Some(SpeedSource::Matrix) => "pedals: routed by gear (reverse: throttle = LT; brake only while rolling), speed from the vehicle's matrix",
                        Some(SpeedSource::Gearbox) => "pedals: routed by gear (reverse: throttle = LT; brake only while rolling), speed from the gearbox estimate (no direction: reverse counts as backward)",
                        None => "pedals: stock (brake = LT, throttle = RT)",
                    });
                }
                let (lt, rt) = pedals::map_pedals(gear, out.mode, speed, input.gas, input.brake);
                // In reverse the throttle is the game's LT: the finder has no trigger to compare (NaN, no evidence).
                let finder_rt = if gear.is_some_and(|g| g < 0) { f32::NAN } else { input.gas };
                game::set_driver(lt, finder_rt, command, out.clutch_disengaged);
                // Not driving (both modes): a neutral virtual pad, the real pad and keyboard reach the game untouched.
                let mut pad = to_pad(&input, &s, in_car, out.consumed);
                if in_car {
                    pad.lt = trigger(lt);
                    pad.rt = trigger(rt);
                    if user.fake_wheel {
                        // The real pad is hidden while driving: pass it through, the wheel's controls replaced.
                        pad = fakewheel::pass_through(fake.real(), pad);
                    }
                }
                pad
            }
            None => {
                game::set_driver(0.0, 0.0, GearCommand::Automatic, false);
                PadOut::default()
            }
        };
        if hooked {
            xinput_hook::hide_slot((user.fake_wheel && in_car).then_some(FAKE_SLOT));
            xinput_hook::set_virtual(Some(pad));
        }

        if !user.fake_wheel {
            let now = Instant::now();
            // Driving with no gearbox state (electric car, gearbox not acquired yet): the spring and damper as at
            // a standstill, so the wheel is not dead.
            let mut car_ffb = if in_car { Some(car.unwrap_or_default()) } else { None };
            if let Some(c) = car_ffb.as_mut() {
                if c.refused {
                    refused_until = Some(now + REFUSED_SHAKE);
                }
                c.refused = refused_until.is_some_and(|t| now < t);
            }
            let effects = ffb::compute(car_ffb.as_ref(), xinput_hook::take_rumble(), &s);
            wheel.apply(&effects);
        }

        game::drain_log(|l| log::line(l));

        if hooked {
            match calls.update(xinput_hook::get_calls(), Instant::now(), focused) {
                Some(CallNews::Started(n)) => {
                    log::line(format!("xinput: game polling through our hook ({n} calls in first 2 s after first call)"))
                }
                Some(CallNews::NoCalls) => log::line(
                    "xinput: no calls through our hook after 30 s — VODKA is not using XInput (SDL3 still loaded?)",
                ),
                None => {}
            }
        }

        if hooked && Instant::now() >= next_check {
            next_check = Instant::now() + HOOK_CHECK;
            xinput_hook::check(focused);
        }

        next_tick += TICK;
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else {
            next_tick = now;
        }
    }
}
