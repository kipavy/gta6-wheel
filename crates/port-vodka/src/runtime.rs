//! The 250 Hz loop wiring the wheel (or the fake wheel), the shifter, the gearbox hook, the virtual pad and
//! the force feedback. Runs on its own thread; the DirectInput `Wheel` is created and used only here.

use std::path::Path;
use std::time::{Duration, Instant};

use game_gta6_xbox_1021 as game;
use wheel_core::devices;
use wheel_core::dinput::{Aux, Scanner, Wheel, HWND as DiHwnd};
use wheel_core::pedals::{self, MatrixTrust};
use wheel_core::settings::{InputPath, Settings, Watcher};
use wheel_core::shaping;
use wheel_core::shifter::Shifter;
use wheel_core::types::{GearCommand, GearMode, PadOut, ShifterOut};
use wheel_core::impact::Jolt;
use wheel_core::{ffb, log, takeover};
use windows_sys::Win32::Foundation::HWND;

use crate::autotest::{self, AfterPilot, Pilot, Watch};
use crate::drive::{self, PlayClock, SpeedSource, Throttled};
use crate::fakewheel::{self, FakeWheel};
use crate::menu::{self as menu_rt, MenuRt};
use crate::sdl_hook::{Health, HealthNews};
use crate::xinput_hook::{CallNews, CallWatch};
use crate::{leds, probe, sdl_hook, window, xinput_hook};

const TICK: Duration = Duration::from_millis(4);
const HOOK_CHECK: Duration = Duration::from_secs(2);
const WINDOW_SEARCH: Duration = Duration::from_secs(1);
/// How often the finder says why no gearbox is acquired yet while driving.
const FINDER_LOG: Duration = Duration::from_secs(3);
/// How long a refused gear change keeps shaking the wheel.
const REFUSED_SHAKE: Duration = Duration::from_millis(150);
/// How long the wheel's SDL gamepad may stay presented without VODKA opening it before the log says so.
const NEVER_OPENED: Duration = Duration::from_secs(3);
/// The pad slot the fake wheel reads (and hides from the game while driving).
const FAKE_SLOT: u32 = 0;
/// A jolt seen later than this (ms) after the game crate found it is not played (it would come after the hit).
const JOLT_FRESH_MS: u64 = 100;
/// The matrix trust check is paused in the game's slow motion and this long (ms) after it.
const TRUST_PAUSE_MS: u64 = 1000;
/// A real wheel counts as read (for the impact poll) this long after its last good read.
const WHEEL_READ_HOLD: Duration = Duration::from_secs(2);

/// The game window, looked for at most once a second while missing. Found without its `larp` class (the largest
/// plain window of the process stands in), it is looked for again every second: a `larp` window, or a larger one
/// once the game's own window replaces a loading one, takes over.
struct GameWindow {
    hwnd: Option<HWND>,
    how: Option<window::Found>,
    next_search: Instant,
    since: Instant,
    /// The process's windows were logged while none was found (once).
    told_none: bool,
}

/// After this long without a game window, the process's windows are logged once.
const WINDOW_NONE_LOG: Duration = Duration::from_secs(10);

impl GameWindow {
    fn new() -> GameWindow {
        let now = Instant::now();
        GameWindow { hwnd: None, how: None, next_search: now, since: now, told_none: false }
    }

    fn get(&mut self) -> Option<HWND> {
        if let Some(h) = self.hwnd {
            if !window::exists(h) {
                self.hwnd = None;
                self.how = None;
                log::line("game window gone");
            } else if self.how == Some(window::Found::Class) {
                return Some(h);
            }
        }
        let now = Instant::now();
        if now < self.next_search {
            return self.hwnd;
        }
        self.next_search = now + WINDOW_SEARCH;
        let all = window::candidates();
        let list = || all.iter().map(window::Candidate::describe).collect::<Vec<_>>().join("; ");
        match window::pick(&all) {
            Some((h, how)) if self.hwnd.map(|o| o as usize) != Some(h) => {
                self.hwnd = Some(h as HWND);
                self.how = Some(how);
                match how {
                    window::Found::Class => log::line(format!("game window found ({h:#x})")),
                    window::Found::Largest => log::line(format!(
                        "game window found ({h:#x}): no `larp` window, the largest visible one of the game stands \
                         in; this process's windows: [{}]",
                        list()
                    )),
                }
            }
            Some((_, how)) => self.how = Some(how),
            None => {
                if self.hwnd.is_none() && !self.told_none && now.duration_since(self.since) >= WINDOW_NONE_LOG {
                    self.told_none = true;
                    log::line(format!(
                        "game window: none found after {} s; this process's windows: [{}]",
                        WINDOW_NONE_LOG.as_secs(),
                        list()
                    ));
                }
            }
        }
        self.hwnd
    }
}

/// The settings the wheel code runs with: the user's, or the fake wheel's overlay on them.
fn active(s: &Settings) -> Settings {
    let mut out = if s.fake_wheel { fakewheel::settings(s) } else { s.clone() };
    wheel_core::preset::apply(&mut out);
    out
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

fn log_autotest(s: &Settings) {
    if s.autotest {
        log::line(format!(
            "autotest = 1: the test pilot starts on key {:#04x} (autotest_key), stopped in a car on a straight empty road",
            s.autotest_key
        ));
    }
}

/// The discovery build (`research`): passed to the game crate, said when on.
fn apply_research(s: &Settings) {
    game::set_research(s.research);
    if s.research {
        log::line(
            "research = 1: discovery logging on (vehicle entry dump and mass scan, steering and the mod's commanded \
             inputs every 250 ms while driving a linked car, auto-drive scan every 100 ms while driving a car; reads \
             only)",
        );
        log::line(format!(
            "research = 1: per-wheel tyre data in gta6_wheel-tyres.log while driving a linked car; step markers on key \
             {:#04x} (mark_key) or View + D-pad Up held 0.5 s",
            s.mark_key
        ));
    }
}

/// `speed_steer_reduction = 0`: accepted but not active in this build (a player-only hook is needed; the global
/// patch is never applied, it would change every car).
fn log_speed_reduction(s: &Settings) {
    if !s.speed_steer_reduction {
        log::line(
            "speed_steer_reduction = 0: not active yet in this build (needs a player-only hook); the game's own \
             speed-sensitive steering reduction stays",
        );
    }
}

/// `steer_direct` changed in the ini while the game runs: the hook is installed at start only.
fn direct_change_line(on: bool, installed: bool) -> &'static str {
    match (on, installed) {
        (true, true) => "steering: steer_direct = 1: direct steering on",
        (true, false) => {
            "steering: steer_direct = 1, but the direct steering hook is not installed (it is installed at start \
             only): restart the game to use it"
        }
        (false, _) => "steering: steer_direct = 0: the game's stock steering",
    }
}

/// `wheel_anim` changed in the ini while the game runs: the cabin wheel's hook is installed at start only.
fn wheel_anim_change_line(on: bool, installed: bool) -> &'static str {
    match (on, installed) {
        (true, true) => "wheel anim: wheel_anim = 1: the cabin wheel follows the wheel",
        (true, false) => "wheel anim: wheel_anim = 1, but its hook is not installed (at start only): restart the game to use it",
        (false, _) => "wheel anim: wheel_anim = 0: the game's own cabin wheel animation",
    }
}

/// `input_path = xinput` (phase 1): VODKA reads host pads through `SDL3.dll` when it loads (from the folder
/// `LARP_SDL_PATH` names, else beside `vodka.exe`) and only falls back to XInput when it does not. Point
/// `LARP_SDL_PATH` at an empty folder of ours so SDL3 fails to load and VODKA uses XInput, the import we hook.
fn force_xinput(dir: &Path) {
    let old = std::env::var_os("LARP_SDL_PATH").filter(|v| !v.is_empty());
    let folder = dir.join("gta6_wheel_nosdl");
    if let Err(e) = std::fs::create_dir_all(&folder) {
        // No folder, no SDL3.dll in it either: the override still works.
        log::line(format!("input: cannot create {} ({e})", folder.display()));
    }
    if let Some(old) = &old {
        log::line(format!("input: LARP_SDL_PATH was {}, overridden (input_path = xinput)", old.to_string_lossy()));
    }
    std::env::set_var("LARP_SDL_PATH", &folder);
    log::line(format!(
        "input: input_path = xinput: VODKA pads forced onto XInput (LARP_SDL_PATH -> {}). PlayStation pads still work \
         in VODKA's default PlayStation mode (its own HID reader reads them, not SDL); lost while this mod runs: pads \
         only SDL3 sees (Switch Pro, generic DirectInput pads) and the launcher's \"SDL\" PlayStation input",
        folder.display()
    ));
}

/// The input path chosen at start, said in the log with VODKA's PlayStation settings that matter to the wheel.
fn log_input_path(user: &Settings) {
    if user.keep_sdl {
        log::line("input: keep_sdl is deprecated (keep_sdl = 1 is input_path = auto); use input_path");
    }
    match user.input_path {
        InputPath::Auto => log::line(
            "input: input_path = auto: VODKA keeps SDL3; the wheel is an SDL gamepad while you drive (real pads' left \
             stick X and triggers muted then), the XInput hooks take over if VODKA uses XInput",
        ),
        InputPath::Sdl => log::line("input: input_path = sdl: the SDL3 wrapper only (no XInput hooks)"),
        InputPath::Xinput => {}
    }
    let dualsense = std::env::var("LARP_DUALSENSE").ok();
    if sdl_hook::dualsense_native(dualsense.as_deref()) {
        log::line(
            "input: WARNING: LARP_DUALSENSE=native (launcher: PlayStation input \"Native\"): while a DualSense / \
             DualShock 4 is connected, VODKA drops every other pad, the wheel included. Set the launcher's PlayStation \
             input to Auto to drive with the wheel",
        );
    }
}

/// Once, the first time the wheel drives: a PlayStation pad left to VODKA's own HID reader cannot be masked.
fn note_sony_pad() {
    let dualsense = std::env::var("LARP_DUALSENSE").ok();
    let ds_sdl = std::env::var("LARP_DS_SDL").ok();
    if sdl_hook::ps_pads_to_hid(dualsense.as_deref(), ds_sdl.as_deref()) && sdl_hook::sony_pad_connected() {
        log::line(
            "input: note: a PlayStation pad is connected; VODKA reads it with its own HID reader, which the mod cannot \
             mask: its left stick and triggers still reach the game while you drive (they would fight the wheel), \
             leave them alone",
        );
    }
}

/// The SDL wrapper's state, told when it says something new.
fn log_health(news: HealthNews, path: InputPath) {
    let loaded = if sdl_hook::sdl3_loaded() { "SDL3.dll loaded" } else { "SDL3.dll not loaded" };
    match news {
        HealthNews::Sdl(n) => {
            let ev = sdl_hook::events();
            let listed = if ev & sdl_hook::EV_NO_ALLOC != 0 {
                " — the wheel cannot be listed (SDL_malloc missing or failed)"
            } else if ev & sdl_hook::EV_COLLISION != 0 {
                " — SDL uses our gamepad id itself: the wheel is not listed"
            } else {
                ""
            };
            log::line(format!(
                "sdl: VODKA reads pads through our SDL3 wrapper ({n} SDL_GetGamepads calls so far); {}{listed}",
                sdl_hook::bound_summary()
            ));
        }
        HealthNews::XinputOnly => log::line(format!(
            "sdl: nothing through the SDL3 wrapper after 10 s of VODKA polling XInput ({loaded}; {}): VODKA is on \
             XInput, the XInput hooks carry the wheel",
            sdl_hook::bound_summary()
        )),
        HealthNews::TooLate => log::line(format!(
            "sdl: nothing through the SDL3 wrapper and no XInput call after 30 s ({loaded}; {}): the SDL wrapper was \
             installed too late (VODKA bound SDL3 before our hook); set input_path = xinput",
            sdl_hook::bound_summary()
        )),
        HealthNews::NoSdl => log::line(format!(
            "sdl: input_path = {}: nothing through the SDL3 wrapper after 30 s ({loaded}; {}). If VODKA binds SDL3 \
             another way now, set input_path = xinput",
            if path == InputPath::Sdl { "sdl" } else { "auto" },
            sdl_hook::bound_summary()
        )),
    }
}

/// The SDL wrapper's events worth one line each (runtime thread).
fn log_sdl_events(ev: u32, told: &mut u32) {
    let new = ev & !*told;
    *told |= ev;
    if new & sdl_hook::EV_OPENED != 0 {
        log::line("sdl: VODKA opened the wheel's SDL gamepad (\"gta6_wheel virtual wheel\")");
    }
    if new & sdl_hook::EV_TABLE_FULL != 0 {
        log::line("sdl: more real pads open than tracked: the extra ones' rumble and raw values are not kept");
    }
    if new & sdl_hook::EV_SONY_SDL != 0 {
        log::line("sdl: a PlayStation pad is read through SDL3 (launcher PlayStation input \"SDL\"): masked like the others");
    }
}

/// Runs forever. `dir` is the DLL's folder (ini and log live there).
pub fn run(dir: &Path) {
    log::init(&dir.join("gta6_wheel.log"));
    log::line(format!("gta6_wheel {} started from {}", env!("CARGO_PKG_VERSION"), dir.display()));
    let (mut watcher, mut user) = Watcher::new(dir.join("gta6_wheel.ini"));
    // The in-game menu (its overlay window is made the first time it opens).
    let mut menu = MenuRt::new(dir.join("gta6_wheel.ini"), &user);
    // First, before VODKA starts its input hub (at the title's GameInputCreate, seconds later): it binds SDL3 then.
    // Read at start only.
    let path = user.input_path;
    log_input_path(&user);
    if path == InputPath::Xinput {
        force_xinput(dir);
    }
    let sdl_on = path != InputPath::Xinput
        && match sdl_hook::install() {
            Ok(line) => {
                log::line(line);
                true
            }
            Err(e) => {
                log::line(format!("sdl: not hooked: {e} (the wheel reaches the game only if VODKA uses XInput)"));
                false
            }
        };
    if user.probe_env {
        let path = dir.join("gta6_wheel_probe.log");
        log::line(format!("probe_env = 1: environment probe logging to {}", path.display()));
        if let Err(e) = std::thread::Builder::new().name("gta6_wheel probe".into()).spawn(move || probe::run(&path)) {
            log::line(format!("probe thread not started: {e}"));
        }
    }
    // Direct steering's hook is installed at start only (`steer_direct` read now).
    let steer_direct_at_start = user.steer_direct;
    // The cabin wheel's hook too (`wheel_anim` read now).
    let wheel_anim_at_start = user.wheel_anim;
    let installer = std::thread::Builder::new().name("gta6_wheel gearbox".into()).spawn(move || {
        // SAFETY: called once, from this dedicated thread, as `install` requires.
        let _ = unsafe { game::install(steer_direct_at_start, wheel_anim_at_start) };
    });
    if let Err(e) = installer {
        log::line(format!("gearbox install thread not started: {e}"));
    }
    xinput_hook::reserve_slot(user.fake_wheel.then_some(FAKE_SLOT));
    let hooked = path != InputPath::Sdl
        && match xinput_hook::install() {
            Ok(()) => true,
            Err(e) => {
                log::line(format!("xinput not hooked: {e} (the wheel cannot reach the game as an XInput pad)"));
                false
            }
        };

    log_mode(&user);
    log_autotest(&user);
    apply_research(&user);
    log_speed_reduction(&user);
    let mut s = active(&user);
    let mut shifter = Shifter::new(s.default_mode);
    let mut wheel = Wheel::new();
    // Pedals, shifter and handbrake on devices of their own (nothing without the device settings).
    let mut aux = Aux::new();
    // The turn-signal stalk (nothing without the indicator settings).
    let mut stalk = wheel_core::indicators::Stalk::default();
    // Every controller, read only while the menu waits for a control to assign.
    let mut scanner = Scanner::new();
    let mut handbrake_pulled = false;
    let mut fake = FakeWheel::new();
    // A gamepad picked up while driving pauses the wheel (`pad_takeover = 1`).
    let mut pad_takeover = takeover::Takeover::default();
    let mut win = GameWindow::new();
    let mut was_focused = false;
    let mut was_in_car = false;
    let mut was_seat = None;
    // The riding line told for this seating.
    let mut riding_told = false;
    let mut had_input = false;
    // At most one line a second (run 5: the source flapped many times a second).
    let mut routing_news: Throttled<Option<SpeedSource>> = Throttled::new(None, 1000);
    let mut trust = MatrixTrust::default();
    // Driving this vehicle, focused and in play, with no gearbox found: for the finder's "electric car" verdict.
    let mut play = PlayClock::default();
    let started = Instant::now();
    let mut refused_until: Option<Instant> = None;
    let mut next_check = Instant::now() + HOOK_CHECK;
    let mut next_finder_log = Instant::now() + FINDER_LOG;
    let mut calls = CallWatch::default();
    let mut pilot = Pilot::default();
    let mut watch = Watch::default();
    // R13 told for this vehicle.
    let mut told_handbrake = false;
    // R13: its state last tick (hysteresis, two ticks of predicted stop).
    let mut handbrake_held = pedals::HoldState::default();
    // After the test pilot: its neutral kept until the driver's first input.
    let mut after_pilot = AfterPilot::default();
    // The vehicle's steering lock, told once per reading.
    let mut lock_news = drive::LockNews::default();
    let mut weight_news = drive::WeightNews::default();
    // The SDL wrapper: whether VODKA reads through it, its events told, the wheel presented, the Sony note.
    let mut health = Health::default();
    let mut sdl_told = 0u32;
    let mut was_presented = false;
    // Since when the wheel is presented and not yet opened by VODKA; the "never opened" line told.
    let mut presented_since: Option<Instant> = None;
    let mut never_open_told = false;
    let mut sony_noted = false;
    // Directional impacts: the last jolt's sequence number seen, and the jolt being played (since when).
    let mut jolt_seq = 0u64;
    // The jolt being played: the jolt, from when, and its number (to stop it if the game crate retracts it).
    let mut jolt: Option<(Jolt, Instant, u64)> = None;
    // When a wheel was last read (the real-wheel impact poll holds 2 s across a failed read).
    let mut wheel_read_at: Option<Instant> = None;
    // The game's auto-drive as last seen, the wheel's follow, and when the fake wheel's follow target was last logged.
    let mut was_autodrive = false;
    let mut follow = ffb::Follow::default();
    let mut follow_logged: Option<Instant> = None;
    // The follow's short gaps, and the hand-back's refused-gear line.
    let mut follow_gap = drive::FollowGap::default();
    let mut hand_back = drive::HandBack::default();
    // The tyre effects (phase 2): the game's clock (ms, slowed in slow motion) and when it last advanced, the "feel
    // on" line told for this seating, the fake wheel's tyre lines.
    let mut game_clock_ms = 0.0f64;
    let mut clock_at = Instant::now();
    let mut feel_told = false;
    let mut tyre_news = drive::TyreNews::default();
    // Eases the aligning torque, the spring hand-over and the flat pull in and out (reversing, stale, dropped).
    let mut tyre_ramp = wheel_core::tyre::TyreRamp::default();
    // The road feel (`road_feel` > 0): the suspension's filters and each wheel's surface, fed every tick.
    let mut road_feel = wheel_core::road::RoadFeel::default();
    let mut next_tick = Instant::now();
    // The driving HUD (`hud = 1`).
    let mut hud_rt = crate::hud::HudRt::default();
    let mut boat_feel = wheel_core::boat::BoatFeel::default();
    let mut boat_at = Instant::now();
    let mut boat_told = None;
    let mut safety = wheel_core::safety::Safety::default();
    let mut car_feel = wheel_core::feel::Feel::default();
    // The clutch stall (`stall = 1`, H-pattern), and when it last ticked.
    let mut stall = wheel_core::stall::Stall::default();
    let mut stall_at = Instant::now();
    let mut creep = wheel_core::creep::Creep::default();
    let mut creep_at = Instant::now();
    let mut top_speed = wheel_core::creep::TopSpeed::default();
    // The driving assists, when they last ticked, and the drift counter-steer they asked for last tick.
    let mut assists = wheel_core::assists::Assists::default();
    let mut assists_at = Instant::now();
    let mut counter_steer = 0.0f32;
    // Gear grinding (`gear_grind = 1`, H-pattern), and when it last ticked.
    let mut grind = wheel_core::clutch::Grind::default();
    let mut grind_at = Instant::now();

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
            if n.autotest != user.autotest || n.autotest_key != user.autotest_key {
                log_autotest(&n);
            }
            if n.research != user.research {
                apply_research(&n);
                if !n.research {
                    log::line("research = 0: discovery logging off");
                }
            }
            if n.speed_steer_reduction != user.speed_steer_reduction {
                if n.speed_steer_reduction {
                    log::line("speed_steer_reduction = 1: the game's speed-sensitive steering reduction stays (stock)");
                } else {
                    log_speed_reduction(&n);
                }
            }
            if n.feel_preset != user.feel_preset {
                log::line(format!(
                    "ffb: driving feel preset {}{}",
                    n.feel_preset.key(),
                    if n.fake_wheel { " (fake wheel: forces not applied)" } else { "" }
                ));
            }
            if n.steer_direct != user.steer_direct {
                log::line(direct_change_line(n.steer_direct, game::direct_installed()));
            }
            if n.wheel_anim != user.wheel_anim {
                log::line(wheel_anim_change_line(n.wheel_anim, game::wheel_anim_installed()));
            }
            user = n;
            s = active(&user);
            menu.reloaded(&user);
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
            // Another vehicle (or none): its matrix speed is trusted until the gearbox disagrees.
            trust.reset();
            told_handbrake = false;
            riding_told = false;
            feel_told = false;
            tyre_news.reset();
            tyre_ramp.reset();
            road_feel.reset();
            stall.reset();
            creep.reset();
            top_speed = wheel_core::creep::TopSpeed::default();
            for l in assists.reset("seat changed") {
                log::line(l);
            }
            counter_steer = 0.0;
            grind = wheel_core::clutch::Grind::default();
            handbrake_held = pedals::HoldState::default();
            after_pilot.clear();
            play.reset();
            match seat {
                Some(v) => log::line(format!(
                    "player in vehicle: {:?} ({})",
                    v.kind,
                    if v.driver { "driver" } else { "passenger" }
                )),
                None => log::line("player on foot"),
            }
        }
        // Driving (`seat.wheel()`), riding as a passenger (input idle, only the impact jolts felt:
        // `passenger_impacts = 1`), or idle.
        let seated = drive::seat_state(seat, &s);
        // While a gamepad has the car, everything below runs as if nobody sat at the wheel.
        let paused = pad_takeover.paused();
        let state = if paused { drive::SeatState::Idle } else { seated };
        let in_car = state == drive::SeatState::Driving;
        // A boat takes the wheel's steering and pedals (stock: throttle RT, brake / astern LT), nothing of the car's.
        let in_boat = state == drive::SeatState::Boat;
        let at_helm = in_car || in_boat;
        let riding = state == drive::SeatState::Riding;
        if in_car != was_in_car {
            was_in_car = in_car;
            log::line(if in_car { "wheel active (driving)" } else { "wheel idle (not driving a car)" });
        }
        if riding && !riding_told {
            riding_told = true;
            log::line("wheel riding (passenger): impacts only");
        }
        fake.set_in_car(at_helm);

        if sdl_on {
            let xi = if hooked { xinput_hook::get_calls() } else { 0 };
            if let Some(news) = health.update(sdl_hook::calls(), xi, Instant::now(), focused, hooked) {
                log_health(news, path);
            }
            log_sdl_events(sdl_hook::events(), &mut sdl_told);
        }
        // VODKA reads pads through the SDL wrapper now (else through XInput, or not yet).
        let sdl_live = sdl_on && health.live();

        let raw = if user.fake_wheel {
            // On the SDL path the real pad is the first SDL pad (raw, before masking); else XInput slot 0.
            let sdl_pad = if sdl_live { sdl_hook::real_pad() } else { None };
            Some(match sdl_pad {
                Some(p) => fake.read_pad(p, focused && !menu.is_open(), user.fake_mode_key),
                None => fake.read(FAKE_SLOT, focused && !menu.is_open(), user.fake_mode_key),
            })
        } else {
            wheel.poll(&user, hwnd.map(DiHwnd), focused)
        };
        // A wheel with built-in pedal axes, found with the axes still untouched: applied now and written to the ini.
        if raw.is_some() && user.wheel_profile {
            if let Some(p) = wheel.vidpid().and_then(|id| wheel_core::profiles::pending(id, &user)) {
                let how = match wheel_core::settings::write_keys(&dir.join("gta6_wheel.ini"), &p.edits()) {
                    Ok(()) => "written to the ini".to_owned(),
                    Err(e) => format!("for this session only, cannot write the ini: {e}"),
                };
                log::line(format!(
                    "wheel profile: {} ({:04x}:{:04x}): gas = {}, brake = {}, clutch = {} ({how})",
                    p.name, p.vidpid.0, p.vidpid.1, p.gas, p.brake, p.clutch
                ));
                p.apply(&mut user);
                s = active(&user);
                menu.reloaded(&user);
            }
        }
        let extra = if user.fake_wheel {
            devices::Extra::default()
        } else {
            aux.poll(&user, hwnd.map(DiHwnd), focused, &wheel, raw.as_ref())
        };
        let binding = menu.capturing();
        let sources = scanner.poll(binding && focused && !user.fake_wheel, &user, hwnd.map(DiHwnd), &wheel, raw.as_ref());
        handbrake_pulled = !binding && raw.as_ref().is_some_and(|r| devices::handbrake(r, &extra, &s, handbrake_pulled));
        if raw.is_some() != had_input {
            had_input = raw.is_some();
            log::line(if had_input { "wheel input: on" } else { "wheel input: off (no wheel or not focused)" });
        }
        // With pad_mute = 0 a pad is part of the wheel's set-up (pedals merged into it): using it is not picking it up.
        let takeover_on = user.pad_takeover && user.pad_mute && !user.fake_wheel && !pilot.active();
        let helm = matches!(seated, drive::SeatState::Driving | drive::SeatState::Boat);
        let pads = if takeover_on && helm {
            let mut p = takeover::PadDrive::default();
            if sdl_on {
                p = sdl_hook::real_drive(p);
            }
            if hooked {
                p = xinput_hook::real_drive(p);
            }
            p
        } else {
            takeover::PadDrive::default()
        };
        let wheel_in = raw.as_ref().map(|r| devices::input(r, &extra, &s));
        match pad_takeover.update(&takeover::Tick {
            now_ms: started.elapsed().as_millis() as u64,
            enabled: takeover_on,
            seated: helm,
            listening: focused && !menu.is_open(),
            autodrive: was_autodrive,
            pads,
            wheel: wheel_in.as_ref(),
            wheel_range_deg: s.wheel_range_deg,
        }) {
            Some(takeover::Change::ToPad) => {
                log::line("takeover: gamepad picked up: the wheel is paused until it, a pedal or a wheel button is touched");
            }
            Some(takeover::Change::ToWheel) => log::line("takeover: the wheel drives again"),
            None => {}
        }
        // The input source actually read this tick (the real wheel; in fake-wheel mode the pad on the slot in use).
        let source_read = drive::source_read(user.fake_wheel, raw.is_some(), fake.pad_read());

        // The game's auto-drive (detected by the game crate while the wheel drives a car): the input sent is neutral
        // (buttons kept) and the wheel follows the car; leaving it hands control back at once.
        let autodrive = drive::autodrive_active(in_car, user.autodrive, game::autodrive_on());
        if autodrive != was_autodrive {
            was_autodrive = autodrive;
            follow.reset();
            follow_gap.reset();
            follow_logged = None;
            if autodrive {
                hand_back = drive::HandBack::default();
            } else {
                hand_back.start(started.elapsed().as_millis() as u64);
            }
            log::line(match (autodrive, user.autodrive_follow, user.fake_wheel) {
                (false, _, _) => "autodrive: control handed back to the wheel".to_owned(),
                (true, false, _) => {
                    "autodrive: no steering sent while it drives (the pedals set its speed); the wheel is left alone \
                     (autodrive_follow = 0)"
                        .to_owned()
                }
                (true, true, true) => {
                    "autodrive: no steering sent while it drives (the pedals set its speed); fake wheel: the follow target is only \
                     logged"
                        .to_owned()
                }
                (true, true, false) => format!(
                    "autodrive: no steering sent while it drives (the pedals set its speed); the wheel follows the car (strength {})",
                    s.autodrive_follow_strength
                ),
            });
        }

        // The acquired gearbox's state (only while driving that car).
        let car = game::player_car();
        let play_ms = play.tick(
            in_car && car.is_none() && focused && game::game_in_play(),
            started.elapsed().as_millis() as u64,
        );
        // Driving with no gearbox acquired yet: why, every 3 s (stops once acquired).
        if in_car && car.is_none() {
            let now = Instant::now();
            if now >= next_finder_log {
                next_finder_log = now + FINDER_LOG;
                if let Some(line) = game::finder_diagnostic(play_ms) {
                    log::line(line);
                }
            }
        } else {
            next_finder_log = Instant::now() + FINDER_LOG;
        }

        // The in-game menu: while open, what it navigates with is hidden from the game (steering and pedals pass).
        let mask = menu.tick(&menu_rt::Tick {
            focused,
            game: hwnd,
            user: &user,
            active: &s,
            wheel: if user.fake_wheel { None } else { raw.as_ref() },
            raw: raw.as_ref(),
            sdl_on,
            xinput_hooked: hooked,
            now_ms: started.elapsed().as_millis() as u64,
            direct_installed: game::direct_installed(),
            sources: &sources,
        });
        // The research build's step marker (mark_key, or View + Up held on a pad): `mark: <n>` in both logs.
        if menu.take_mark() {
            game::research_mark();
        }
        let user_input = raw.filter(|_| !paused).map(|r| {
            let mut i = devices::input(&r, &extra, &s);
            i.buttons &= !wheel_core::indicators::owned(&s);
            mask.input(&mut i);
            if binding {
                // The control being assigned drives nothing.
                (i.steer, i.gas, i.brake, i.clutch, i.buttons) = (0.0, 0.0, 0.0, 0.0, 0);
            }
            i
        });
        // The vehicle's steering lock (real wheel only; read by the game crate's poller): None keeps the phase-1
        // mapping (steer_lock_deg), but only without a linked car or with steer_ratio = 0: in a linked car with no valid
        // lock, steer_lock_default_deg applies.
        let raw_lock = if in_car && !user.fake_wheel { game::player_steer_lock() } else { None };
        // Its mass (real wheel only, in the sanity range): None keeps steer_ratio and an FFB weight of 1.0.
        let mass = if in_car && !user.fake_wheel { game::player_mass() } else { None };
        let linked = in_car && !user.fake_wheel && game::player_linked();
        let vehicle_steer = drive::vehicle_mapping(raw_lock, linked, mass, &s);
        for l in lock_news.update(vehicle_steer, s.wheel_range_deg) {
            log::line(l);
        }
        if let Some(l) = weight_news.update(mass, &s) {
            log::line(l);
        }
        let steer = vehicle_steer.map(|(_, v, _)| v);
        let motion = game::vehicle_motion();

        // The test pilot (autotest = 1): while its test runs it drives in place of the driver, through the same
        // routing below; any real input stops it (then the driver's input is used again on the next tick).
        let pilot_controls = if user.autotest || pilot.active() {
            let sample = autotest::Sample {
                now_ms: started.elapsed().as_millis() as u64,
                speed_kmh: motion.map(|m| m.0),
                // As last judged (updated below each tick): the pilot never measures with a distrusted matrix.
                trusted: motion.is_some() && trust.trusted(),
                gear: car.map(|c| c.gear),
                rpm: car.map_or(0.0, |c| c.rpm),
                identity: game::gearbox_identity(),
                waiting: game::gearbox_waiting(),
                forward_gears: game::forward_gears(),
                vehicle: seat.filter(|v| v.driver).map(|v| v.ptr),
                focused,
            };
            let cfg = autotest::Config { enabled: user.autotest, key: user.autotest_key, fake_wheel: user.fake_wheel };
            let out = autotest::update(&mut pilot, &mut watch, &autotest::RealInputs, cfg, &sample, seat, user_input);
            for l in out.lines {
                log::line(l);
            }
            if out.ended {
                after_pilot.start();
            }
            if out.ended && user.fake_wheel {
                // The keys as they are now (no gear key held: the H-gate in neutral, as the pilot left the car), not a
                // gear latched before the test, nor the game's automatic (run 7b: R shown 12 ms after the pilot let go).
                fake.release_latch();
            }
            out.controls
        } else {
            None
        };

        // Direct steering (`steer_direct = 1`, hook installed): the target for the game's steering function, every
        // tick (the hook drops it after 100 ms). None (turned off, not driving, the test pilot, no mapping) clears it
        // at once: the game's stock steering. Fake-wheel mode too, from the pad stick. The stick below is sent as
        // before either way (overridden in the game; the stock path if the hook is off).
        game::set_steer_direct(drive::direct_target(&drive::DirectAsk {
            steer_direct: user.steer_direct && game::direct_installed(),
            in_car,
            pilot: pilot_controls.is_some() || pilot.active(),
            // Only an input read this tick: otherwise no target, and the hook's freshness falls back to the stock path.
            input: user_input.as_ref().filter(|_| source_read),
            raw_lock: if in_car { game::player_steer_lock() } else { None },
            mass_kg: if in_car { game::player_mass() } else { None },
            s: &s,
        })
        .map(|(t, lock)| ((t + counter_steer).clamp(-1.0, 1.0), lock)));
        // The cabin wheel (`wheel_anim = 1`, hook installed): the wheel's whole angle, every tick (dropped by the hook
        // after 100 ms; None: the game's own animation at once).
        game::set_wheel_angle(drive::cabin_wheel_deg(
            user.wheel_anim && game::wheel_anim_installed(),
            in_car,
            pilot_controls.is_some() || pilot.active(),
            user_input.as_ref().filter(|_| source_read),
            &s,
        ));

        // The driver restarted a stalled engine this tick (for the starter's pulse).
        let mut restarted = false;
        let pad = match user_input {
            Some(user_in) => {
                let mut out = shifter.update_with(&user_in, devices::lever_buttons(&extra, &s), &s);
                if out.mode_changed {
                    log::line(format!("gear mode: {:?}", out.mode));
                }
                let (input, command) = match pilot_controls {
                    Some(c) => {
                        // The pilot's H-pattern command and pedals, steering centred, no clutch, no buttons.
                        out = ShifterOut {
                            command: c.command,
                            clutch_disengaged: false,
                            mode: GearMode::HPattern,
                            consumed: 0,
                            mode_changed: false,
                        };
                        (c.input(), c.command)
                    }
                    None => {
                        let driver = if user.fake_wheel { fake.gear_command(out.command) } else { out.command };
                        let kept = after_pilot.active();
                        let command = after_pilot.command(&user_in, driver);
                        if kept && !after_pilot.active() {
                            log::line("autotest: your input: the pilot's neutral is released");
                        }
                        (user_in, command)
                    }
                };
                // Gear grinding: a gear put in without the clutch is held in neutral, the wheel shaking.
                let grind_dt = grind_at.elapsed().as_secs_f32();
                grind_at = Instant::now();
                let ground = grind.update(
                    user.gear_grind
                        && in_car
                        && !autodrive
                        && pilot_controls.is_none()
                        && out.mode == GearMode::HPattern,
                    command,
                    out.clutch_disengaged,
                    grind_dt,
                );
                if let Some(l) = &ground.line {
                    log::line(l);
                }
                if ground.grinding {
                    refused_until = Some(Instant::now() + REFUSED_SHAKE);
                }
                let command = ground.command;
                // The game's auto-drive drives: no steering (the pedals pass: they set its speed), the game's own gear
                // choice (a held H-pattern gear or neutral would fight the AI); the buttons pass, to take back control.
                let ad_neutral = autodrive && pilot_controls.is_none();
                let (input, command) = if ad_neutral {
                    (drive::autodrive_input(&input), GearCommand::Automatic)
                } else {
                    (input, command)
                };
                // The vehicle's own speed, unless the gearbox clearly disagrees (then the gearbox estimate).
                if let Some(c) = car {
                    let now_ms = started.elapsed().as_millis() as u64;
                    let matrix_kmh = motion.map(|m| m.0);
                    // In the game's slow motion and 1 s after it, the check is paused (run 13: the crash camera
                    // spun the car, -40 km/h against 81% in 5th, and the matrix was dropped for the vehicle).
                    if game::slow_motion_within(TRUST_PAUSE_MS) {
                        if trust.pause(now_ms) {
                            log::line(
                                "speed: the vehicle's matrix trusted again (its distrust came with a slow motion)",
                            );
                        }
                    } else if trust.update(matrix_kmh, c.gear, c.speed_fraction, c.idle_fraction, now_ms) == Some(false) {
                        log::line(format!(
                            "speed: the vehicle's matrix reads {:.1} km/h while the gearbox says {:.0}% of top speed \
                             in gear {} for over 1 s: not trusted in this vehicle, the pedals use the gearbox estimate",
                            matrix_kmh.unwrap_or(0.0),
                            c.speed_fraction * 100.0,
                            c.gear
                        ));
                    }
                }
                let matrix = motion.filter(|_| trust.trusted());
                if in_boat {
                    (out.mode, out.consumed) = (GearMode::Automatic, 0);
                }
                // The driving assists (all off by default: the input then passes as it is).
                let driver_gas = input.gas;
                let assist_dt = assists_at.elapsed().as_secs_f32();
                assists_at = Instant::now();
                let assists_on = wheel_core::assists::any_enabled(&s);
                let drift_on = assists_on && in_car && s.drift_assist > 0;
                let assist = assists.tick(
                    &wheel_core::assists::AssistIn {
                        input: &input,
                        safe: in_car
                            && focused
                            && source_read
                            && !ad_neutral
                            && pilot_controls.is_none()
                            && !stall.stalled()
                            && game::game_in_play(),
                        gear: match command {
                            GearCommand::Hold(n) => Some(n),
                            GearCommand::Sequential(_) => car.map(|c| c.seq_held.unwrap_or(c.gear)),
                            GearCommand::Automatic => car.map(|c| c.gear),
                        },
                        manual: command != GearCommand::Automatic,
                        clutch_in: out.clutch_disengaged,
                        gearbox: car.is_some(),
                        revs: car.filter(|c| c.top_rpm > 0.0).map(|c| c.rpm / c.top_rpm),
                        motion: matrix,
                        lock_deg: if drift_on {
                            game::player_steer_lock().and_then(|raw| {
                                let (deg, unit) = shaping::game_lock_deg(raw, s.steer_lock_default_deg);
                                (unit != shaping::LockUnit::Default).then_some(deg)
                            })
                        } else {
                            None
                        },
                        tyres: if drift_on { game::tyre_state() } else { None },
                        dt_s: assist_dt,
                    },
                    &s,
                );
                for l in &assist.lines {
                    log::line(l);
                }
                counter_steer = assist.steer;
                if in_car {
                    out.consumed |= wheel_core::assists::consumed(&s);
                }
                let input = drive::with_counter_steer(
                    &wheel_core::types::WheelInput { gas: assist.gas, ..input },
                    counter_steer,
                    steer,
                    &s,
                );
                // The idle creep, from the driver's pedals, added to the throttle the game gets.
                let creep_dt = creep_at.elapsed().as_secs_f32();
                creep_at = Instant::now();
                let own_idle = car.and_then(|c| {
                    if let (Some(m), GearCommand::Hold(g)) = (matrix, command) {
                        if g == c.gear && g != 0 && !out.clutch_disengaged && input.clutch < 0.15 {
                            top_speed.learn(m.0, c.speed_fraction, c.idle_fraction);
                        }
                    }
                    top_speed.idle_kmh(c.idle_fraction)
                });
                match command {
                    GearCommand::Hold(gear)
                        if user.creep
                            && in_car
                            && !in_boat
                            && !ad_neutral
                            && pilot_controls.is_none()
                            && !stall.stalled()
                            && out.mode == GearMode::HPattern =>
                    {
                        creep.update(&wheel_core::creep::CreepIn {
                            gear,
                            clutch: input.clutch,
                            brake: input.brake,
                            speed_kmh: matrix.map_or(0.0, |m| m.0),
                            idle_kmh: own_idle,
                            dt_s: creep_dt,
                        });
                    }
                    _ => creep.reset(),
                }
                let idle_gas = match matrix {
                    Some(m) if !out.clutch_disengaged && !handbrake_pulled => creep.throttle(m.0),
                    _ => 0.0,
                };
                let d = drive::drive_pad(&drive::Driving {
                    input: &wheel_core::types::WheelInput { gas: input.gas.max(idle_gas), ..input },
                    s: &s,
                    out: &out,
                    command: if in_boat { GearCommand::Automatic } else { command },
                    in_car: at_helm,
                    car,
                    matrix,
                    // The pilot passes no real pad through (it is untouched anyway, or the test stops).
                    handbrake_held,
                    steer,
                    fake_real: user
                        .fake_wheel
                        .then(|| if pilot_controls.is_some() { PadOut::default() } else { fake.real() }),
                });
                if let Some(routing) = routing_news.update(d.routing, started.elapsed().as_millis() as u64) {
                    log::line(match routing {
                        Some(SpeedSource::Matrix) => {
                            "pedals: routed by gear (reverse: throttle = LT; brake only while rolling), speed from \
                             the vehicle's matrix"
                        }
                        Some(SpeedSource::Gearbox) => {
                            "pedals: routed by gear (reverse: throttle = LT; brake only while rolling), speed from \
                             the gearbox estimate (no direction: reverse counts as backward)"
                        }
                        None => "pedals: stock (brake = LT, throttle = RT)",
                    });
                }
                handbrake_held = d.hold;
                if d.handbrake && !told_handbrake {
                    told_handbrake = true;
                    log::line("pedals: holding with the handbrake at a stop (R13; in a forward gear or neutral the drive is cut too)");
                }
                if let Some(l) = pilot.stop_trace(started.elapsed().as_millis() as u64, d.handbrake, d.cut, matrix.map(|m| m.0)) {
                    log::line(l);
                }
                // The clutch: the switch at clutch_threshold, or with `clutch_bite = 1` the pedal's bite zone.
                let bite = user.clutch_bite
                    && in_car
                    && !ad_neutral
                    && pilot_controls.is_none()
                    && out.mode != GearMode::Automatic
                    && command != GearCommand::Automatic;
                let clutch_drive = wheel_core::clutch::drive(bite, input.clutch, out.clutch_disengaged, &s);
                // R13 in a forward gear or neutral cuts the drive as the clutch does (the engaged gear kept).
                // The clutch stall: from the driver's own pedals, not while the pilot or the auto-drive drives.
                let stall_dt = stall_at.elapsed().as_secs_f32();
                stall_at = Instant::now();
                let may_stall = user.stall
                    && in_car
                    && !ad_neutral
                    && pilot_controls.is_none()
                    && out.mode == GearMode::HPattern;
                let event = match command {
                    GearCommand::Hold(gear) if may_stall => stall.update(&wheel_core::stall::StallIn {
                        gear,
                        clutch_in: clutch_drive.stall_free || assist.cut,
                        gas: driver_gas,
                        brake: input.brake,
                        speed_kmh: matrix.map(|m| m.0),
                        creeping: creep.active(),
                        dt_s: stall_dt,
                    }),
                    _ => stall.off(),
                };
                match event {
                    Some(wheel_core::stall::StallEvent::Stalled) => {
                        log::line(format!(
                            "stall: engine stalled ({command:?}, {:.1} km/h, throttle {:.2}, brake {:.2})",
                            matrix.map_or(0.0, |m| m.0),
                            driver_gas,
                            input.brake
                        ));
                        // The jolt in the wheel: the same shake as a refused gear.
                        refused_until = Some(Instant::now() + REFUSED_SHAKE);
                    }
                    Some(wheel_core::stall::StallEvent::Restart) => {
                        restarted = may_stall;
                        log::line("stall: restarting the engine");
                    }
                    None => {}
                }
                game::set_stalled(user.stall, stall.stalled());
                let clutch = (clutch_drive.cut || d.cut || stall.stalled() || assist.cut) && !ad_neutral;
                game::set_clutch_slip(clutch_drive.partial.filter(|_| !clutch));
                // After auto-drive: the held gear refused by the over-rev guard (the lever left too low), told once.
                if !ad_neutral {
                    let refused = car.is_some_and(|c| c.refused);
                    if let Some(l) = hand_back.check(started.elapsed().as_millis() as u64, command, refused) {
                        log::line(l);
                    }
                }
                game::set_driver(d.game_lt, d.finder_rt, command, clutch, matrix.map(|m| m.0));
                let mut pad = d.pad;
                // Freewheel: with the drive cut and nobody braking, the trigger that keeps the game from braking.
                // Creeping too: over the idle speed there is no idle throttle left, and the game would brake.
                let free = command == GearCommand::Hold(0)
                    || (clutch_drive.cut && !stall.stalled())
                    || creep.gear().is_some();
                if let Some(m) = matrix {
                    if user.freewheel
                        && free
                        && creep.coasting_now(
                            command == GearCommand::Hold(0) || clutch_drive.cut,
                            started.elapsed().as_millis() as u64,
                        )
                        && in_car
                        && !in_boat
                        && !ad_neutral
                        && pilot_controls.is_none()
                        && command != GearCommand::Automatic
                        && !handbrake_pulled
                        && !d.handbrake
                        && input.brake < 0.05
                    {
                        let (lt, rt) = wheel_core::creep::coast_triggers(match command {
                            // Stopped in reverse gear, backward is the way to go (the other trigger asks for 1st).
                            GearCommand::Hold(-1) if m.0 < 0.5 => -1.0,
                            _ => m.0,
                        });
                        (pad.lt, pad.rt) = (pad.lt.max(lt), pad.rt.max(rt));
                    }
                }
                pad
            }
            None => {
                creep.reset();
                for l in assists.reset("no wheel input") {
                    log::line(l);
                }
                counter_steer = 0.0;
                grind = wheel_core::clutch::Grind::default();
                game::set_clutch_slip(None);
                handbrake_held = pedals::HoldState::default();
                if paused {
                    // A stalled engine is not left stalled for the gamepad.
                    stall.reset();
                    game::set_stalled(user.stall, false);
                }
                game::set_driver(0.0, 0.0, GearCommand::Automatic, false, None);
                PadOut::default()
            }
        };
        // The menu's navigation buttons, hidden from the virtual pad and every real pad while it is open.
        let pad = PadOut { buttons: mask.pad_buttons(pad.buttons), ..pad };
        // The player's own handbrake lever, after the menu's mask (its A is not a menu press).
        let pad = drive::with_handbrake(pad, handbrake_pulled && in_car && user_input.is_some() && !pilot.active());
        // The turn-signal stalk. While the menu is open its moves wait (the D-pad is hidden from the game then).
        // Same while the wheel is paused; out of the car the stalk starts over.
        let signals = if !in_car || user.fake_wheel || pilot.active() {
            stalk = wheel_core::indicators::Stalk::default();
            0
        } else if user_input.is_none() || menu.is_open() {
            0
        } else {
            let held = wheel_core::indicators::buttons(raw.as_ref(), &extra, &s);
            let direct = wheel_core::indicators::stays(&s) && game::signals_ready();
            let out = stalk.tick(held, &s, direct, started.elapsed().as_millis() as u64);
            if let Some(side) = out.set {
                use wheel_core::shaping::{DPAD_LEFT, DPAD_RIGHT};
                game::set_signals(side == DPAD_LEFT, side == DPAD_RIGHT);
            }
            out.pad
        };
        let pad = PadOut { buttons: pad.buttons | signals, ..pad };
        if hooked {
            xinput_hook::set_menu_mask(mask.pad);
        }
        if sdl_on {
            sdl_hook::set_menu_mask(mask.pad);
        }
        // The LX and triggers sent to the game this tick, for the research line (one relaxed store).
        game::set_commanded(user_input.map(|_| (pad.lx, pad.lt, pad.rt)));
        if hooked {
            xinput_hook::hide_slot((user.fake_wheel && at_helm).then_some(FAKE_SLOT));
            xinput_hook::set_virtual(Some(pad));
        }
        if sdl_on {
            // The SDL gamepad exists only while the wheel (or the fake wheel) drives a car; the real pads' LX and
            // triggers (LB too in fake mode, its clutch; LY too with a real wheel, as VODKA takes the whole stick
            // pushed furthest) are muted only then, and only once VODKA has our pad open. Otherwise untouched.
            let presented = at_helm && user_input.is_some();
            sdl_hook::set_virtual(presented.then_some(pad));
            let mute = presented && (user.pad_mute || user.fake_wheel);
            sdl_hook::set_mask(mute, presented && user.fake_wheel, mute && !user.fake_wheel);
            if presented != was_presented {
                was_presented = presented;
                presented_since = presented.then(Instant::now);
                if sdl_live {
                    log::line(if presented && !mute {
                        "sdl: wheel presented as an SDL gamepad; real pads not muted (pad_mute = 0)"
                    } else if presented {
                        "sdl: wheel presented as an SDL gamepad; real pads muted once VODKA opens it"
                    } else {
                        "sdl: wheel's SDL gamepad removed; real pads untouched"
                    });
                }
            }
            if let Some(since) = presented_since {
                if sdl_hook::virtual_open() {
                    presented_since = None;
                } else if sdl_live && !never_open_told && since.elapsed() >= NEVER_OPENED {
                    never_open_told = true;
                    presented_since = None;
                    log::line(format!(
                        "sdl: the wheel's SDL gamepad was presented 3 s ago but VODKA has not opened it (its 4 pad slots \
                         full, or not listed: {}); real pads are not muted, the wheel does not reach the game",
                        sdl_hook::bound_summary()
                    ));
                }
            }
        }
        if at_helm && user_input.is_some() && !sony_noted {
            sony_noted = true;
            note_sony_pad();
        }

        // The boat's force feedback, from its motion (the fake wheel only logs it).
        let boat_dt = boat_at.elapsed().as_secs_f32();
        boat_at = Instant::now();
        let boat_out = if in_boat {
            boat_feel.tick(game::boat_frame(), motion.map_or(0.0, |m| m.0), boat_dt)
        } else {
            boat_feel.reset();
            None
        };
        if user.fake_wheel {
            let key = boat_out.map(|b| (b.aground, b.airborne));
            if key != boat_told {
                boat_told = key;
                if let Some(b) = boat_out {
                    log::line(format!(
                        "boat: fake wheel (not applied): {:.0} km/h aground={} airborne={} vib={:?}",
                        motion.map_or(0.0, |m| m.0),
                        u8::from(b.aground),
                        u8::from(b.airborne),
                        b.vib
                    ));
                }
            }
        }
        // Directional impacts: the speed thread polls the matrix finely while driving, felt with a real wheel and
        // force feedback on; in fake-wheel mode only detected and logged ("impact:" lines), to check false positives
        // with a pad. impacts = 0 leaves it exactly as before.
        // A real wheel read this tick (`had_input` is `raw.is_some()` for this tick), held 2 s: one failed read must
        // not turn the 4 ms matrix poll off and on.
        let tick = Instant::now();
        if had_input {
            wheel_read_at = Some(tick);
        }
        let wheel_read = wheel_read_at.is_some_and(|t| tick.saturating_duration_since(t) < WHEEL_READ_HOLD);
        // Riding as a passenger: the same, from the car the player sits in (nothing else of driving runs then).
        let (impacts_on, impacts_detect) = drive::impacts_wanted(state, user.fake_wheel, wheel_read, &s);
        game::set_impacts_riding(riding);
        game::set_impacts(impacts_detect, s.impact_threshold_g, s.impact_threshold_long_g);
        // Auto-drive follow (`autodrive_follow = 1`): the wheel angle for the game's steering (the vehicle's mapping
        // run backwards). The fake wheel only logs it, once every 5 s.
        let follow_deg = if autodrive && user.autodrive_follow {
            game::autodrive_steer().map(|w| drive::follow_target_deg(w, steer, &s))
        } else {
            None
        };
        // The tyres, the surface and damage (phase 2): from the poller's state while driving, not while the game's
        // auto-drive drives (nor as a passenger: no state then). Vibrations run in game time (the jolts' slow motion).
        let clock_now = Instant::now();
        let factor = game::time_factor();
        let real_dt_s = clock_now.saturating_duration_since(clock_at).as_secs_f32();
        game_clock_ms += f64::from(real_dt_s) * 1000.0 * f64::from(factor);
        clock_at = clock_now;
        let state = if in_car && !autodrive { game::tyre_state() } else { None };
        // The steady forces through the ramp: live while the fronts roll forward; on reversing, a stale or a dropped
        // state the last ones ease to 0 over 0.3 s (a dropped state keeps a wheel-less state while easing out).
        let live = state.filter(|t| t.forward()).map(|t| wheel_core::tyre::effects(&t, game_clock_ms as u64, &s).steady());
        let was_active = tyre_ramp.active();
        let steady = tyre_ramp.step(live, real_dt_s);
        let feel = state
            .or_else(|| was_active.then(wheel_core::tyre::TyreState::default))
            .map(|state| wheel_core::tyre::TyreFeel {
                state,
                game_ms: game_clock_ms as u64,
                time_factor: factor,
                steady: Some(steady),
            });
        // The road feel (issue #1): the suspension read every tick (a few guarded reads, only with road_feel > 0 and a
        // live tyre state); None (road_feel = 0, nothing read): the tyre texture as before. The bump torque follows the
        // direction of travel (turned round reversing, none creeping).
        let road = match state {
            Some(t) if s.road_feel > 0.0 => {
                let read = game::road_read();
                road_feel.tick(read.as_ref(), real_dt_s, t.speed_kmh(), t.direction(), game_clock_ms as u64, &s)
            }
            _ => {
                road_feel.reset();
                None
            }
        };
        let tyre_out = feel.map(|f| {
            let mut o = wheel_core::tyre::effects(&f.state, f.game_ms, &s);
            (o.blend, o.sat, o.pull) = (steady.blend, steady.sat, steady.pull);
            if let Some(r) = road {
                o.texture = r.texture;
            }
            o
        });
        game::set_tyre_sat(tyre_out.map(|o| o.sat));
        if feel.is_some() && !feel_told {
            feel_told = true;
            log::line(drive::tyre_feel_line(&s, user.fake_wheel));
        }
        // The fake wheel: computed and logged, not applied.
        if user.fake_wheel {
            if let (Some(f), Some(o)) = (feel, tyre_out) {
                if tyre_news.due(started.elapsed().as_millis() as u64, &o, &f.state) {
                    log::line(drive::tyre_fake_line(&o, &f.state, road.map(|r| r.torque)));
                }
            }
        }
        if user.fake_wheel {
            if let Some(t) = follow_deg {
                if follow_logged.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
                    follow_logged = Some(Instant::now());
                    log::line(format!("autodrive: follow target {t:+.1} wheel deg (fake wheel: no force)"));
                }
            }
        }
        // The car's own effects (ABS, gear changes, the engine): computed in both modes, applied with a real wheel.
        let feel_out = car_feel.tick(
            &wheel_core::feel::FeelIn {
                now_ms: started.elapsed().as_millis() as u64,
                active: in_car && !autodrive && user_input.is_some() && game::game_in_play(),
                car,
                gas: user_input.map_or(0.0, |i| i.gas),
                brake: user_input.map_or(0.0, |i| i.brake),
                kmh: motion.map(|m| m.0),
                stalled: stall.stalled(),
                lugging: stall.lugging(),
                restarted,
                grounded: state
                    .filter(|t| t.wheels.iter().all(Option::is_some))
                    .map(|t| t.wheels.iter().flatten().any(|w| w.on)),
            },
            &s,
        );
        for what in &feel_out.started {
            log::line(if user.fake_wheel {
                format!("ffb: fake wheel (not applied): {what}")
            } else {
                format!("ffb: {what}")
            });
        }
        // What the wheel was given this tick (the HUD's force bar).
        let mut ffb_out = None;
        if !user.fake_wheel {
            let now = Instant::now();
            // A new jolt (each one once, only if fresh): played from when the game crate saw it.
            if let Some((seq, j, age_ms)) = game::latest_jolt() {
                if seq != jolt_seq {
                    jolt_seq = seq;
                    if impacts_on && age_ms <= JOLT_FRESH_MS {
                        jolt = Some((j, now.checked_sub(Duration::from_millis(age_ms)).unwrap_or(now), seq));
                        // A kerb jolt kicks the wheel for this kerb already: the road feel's bump torque stands
                        // aside meanwhile and a little after (felt once; its thud stays).
                        if j.kerb {
                            let left_ms = u64::from(j.ms).saturating_sub(age_ms);
                            road_feel.mute_bumps(left_ms as f32 / 1000.0 + wheel_core::road::KERB_MUTE_AFTER_S);
                        }
                    }
                }
            }
            // A jolt the game crate retracted (a slow motion began right after it: the slowdown, not a hit): stopped.
            if !impacts_on || jolt.is_some_and(|(_, _, n)| game::retracted_jolt() == n) {
                jolt = None;
            }
            // The jolt being played, while it lasts (with its time since it started).
            let jolt_now = jolt.and_then(|(j, at, _)| {
                let elapsed = now.saturating_duration_since(at).as_millis() as u64;
                (elapsed < u64::from(j.ms)).then_some((j, elapsed))
            });
            // Driving with no gearbox state (electric car, gearbox not acquired yet): the spring and damper as at
            // a standstill, so the wheel is not dead.
            let mut car_ffb = if in_car { Some(car.unwrap_or_default()) } else { None };
            if in_boat {
                car_ffb = Some(wheel_core::types::CarState {
                    speed_fraction: boat_out.map_or(0.0, |b| b.speed_fraction),
                    jolt: jolt_now,
                    ..Default::default()
                });
            }
            if let Some(c) = car_ffb.as_mut() {
                if c.refused {
                    refused_until = Some(now + REFUSED_SHAKE);
                }
                c.refused = refused_until.is_some_and(|t| now < t);
                // The end stop past the game's full lock (the driver's own wheel angle).
                c.past_lock_deg = match (steer, user_input) {
                    (Some(v), Some(i)) => shaping::past_lock_deg(shaping::wheel_deg(&i, &s), v, s.wheel_range_deg),
                    _ => 0.0,
                };
                // Heavier wheel by vehicle mass (None: weight 1.0, as before).
                c.mass_kg = mass;
                // The jolt being played, while it lasts.
                c.jolt = jolt_now;
                // The tyres (the follow and riding leave them out).
                c.tyres = feel;
                // (Muted by a kerb jolt found this tick: its torque already left out.)
                c.road = road.map(|r| if road_feel.muted() { wheel_core::road::RoadOut { torque: 0.0, ..r } } else { r });
                c.road_channel = wheel.road_channel(c.road.is_some() && s.ffb);
            }
            // The title's rumble request: from the SDL pads (any of them, VODKA routes it to the last pad used) on
            // the SDL path, else from the XInput virtual pad.
            let rumble = if sdl_live { sdl_hook::take_rumble() } else { xinput_hook::take_rumble() };
            // Riding as a passenger: the damper and the jolt; the wheel does not follow the road.
            // Auto-drive with the follow on: a position servo in place of the centring spring, held through a gap of
            // up to 200 ms (the game's steering or the wheel unread); after a stall or a runaway, the normal effects
            // for the rest of the spell.
            let now_ms = started.elapsed().as_millis() as u64;
            let mode = if autodrive && user.autodrive_follow && !follow.stopped() {
                follow_gap.mode(follow_deg, user_input.map(|i| shaping::wheel_deg(&i, &s)), now_ms)
            } else {
                drive::FollowMode::Normal
            };
            // Outside the servo (a gap, or the normal effects), the stall and runaway windows start over.
            if !matches!(mode, drive::FollowMode::Servo { .. }) {
                follow.clear_windows();
            }
            let mut effects = match (riding, mode) {
                (true, _) => ffb::compute_riding(jolt_now, &s),
                (false, drive::FollowMode::Servo { target, pos }) => {
                    let out = follow.tick(target, pos, now_ms, &s);
                    if out.stalled_now {
                        log::line(format!(
                            "autodrive: the wheel stays over {:.0} deg from the car's steering for {} ms (held, or \
                             the force turns it the wrong way): the follow stops until the next auto-drive",
                            ffb::FOLLOW_STALL_DEG,
                            ffb::FOLLOW_STALL_MS
                        ));
                    }
                    if out.runaway_now {
                        log::line(format!(
                            "autodrive: the wheel runs away from the car's steering (over {:.0} deg and moving away for \
                             {} ms: the force turns it the wrong way; impact_strength's sign sets the direction): the \
                             follow stops until the next auto-drive",
                            ffb::FOLLOW_RUNAWAY_DEG,
                            ffb::FOLLOW_RUNAWAY_MS
                        ));
                    }
                    if follow.stopped() {
                        ffb::compute(car_ffb.as_ref(), rumble, &s)
                    } else {
                        ffb::compute_follow(car_ffb.as_ref(), rumble, out.force, &s)
                    }
                }
                (false, drive::FollowMode::Hold) => ffb::compute_follow(car_ffb.as_ref(), rumble, 0, &s),
                (false, drive::FollowMode::Normal) => ffb::compute(car_ffb.as_ref(), rumble, &s),
            };
            if let Some(b) = boat_out {
                effects = wheel_core::boat::apply(effects, &b, &s);
            }
            let servo = matches!(mode, drive::FollowMode::Servo { .. } | drive::FollowMode::Hold);
            effects = feel_out.apply(effects, jolt_now.is_some() && s.impacts, &s);
            if paused {
                effects = wheel_core::types::Effects::default();
            }
            effects = ffb::min_force(effects, servo, &s);
            let (effects, event) = safety.apply(
                effects,
                &wheel_core::safety::SafetyIn {
                    now_ms,
                    helm: at_helm && user_input.is_some(),
                    wheel_deg: user_input.map(|i| shaping::wheel_deg(&i, &s)),
                    servo,
                    sliding: feel.and_then(|f| f.state.alpha_r_deg).is_some_and(|a| a.abs() >= 8.0),
                },
                &s,
            );
            if let Some(ev) = event {
                log::line(drive::safety_line(ev, false));
            }
            let sent = ffb::invert(effects, &s);
            ffb_out = raw.map(|_| sent);
            wheel.apply(&sent);
        } else {
            // The fake wheel: nothing applied; what the safety pass would do is logged.
            let (_, event) = safety.apply(
                wheel_core::types::Effects::default(),
                &wheel_core::safety::SafetyIn {
                    now_ms: started.elapsed().as_millis() as u64,
                    helm: at_helm && user_input.is_some(),
                    ..Default::default()
                },
                &s,
            );
            if let Some(ev) = event {
                log::line(drive::safety_line(ev, true));
            }
        }
        hud_rt.tick(&crate::hud::Tick {
            now_ms: started.elapsed().as_millis() as u64,
            game: hwnd,
            driving: in_car && focused && !menu.is_open(),
            user: &user,
            input: user_input.as_ref(),
            car: car.as_ref(),
            effects: ffb_out,
        });

        // Rev shift LEDs (`shift_leds = 1`): atomics only, the devices are handled on their own thread.
        leds::update(
            user.shift_leds,
            car.filter(|c| in_car && focused && c.top_rpm > 1.0).map(|c| c.rpm / c.top_rpm),
            started.elapsed().as_millis() as u64,
        );

        game::drain_log(|l| log::line(l));

        if hooked {
            match calls.update(xinput_hook::get_calls(), Instant::now(), focused) {
                Some(CallNews::Started(n)) => {
                    log::line(format!("xinput: game polling through our hook ({n} calls in first 2 s after first call)"))
                }
                Some(CallNews::NoCalls) => {
                    if sdl_on && sdl_hook::calls() > 0 {
                        log::line("xinput: no calls through our hook after 30 s — expected, VODKA reads pads through SDL3")
                    } else {
                        log::line(
                            "xinput: no calls through our hook after 30 s — VODKA is not using XInput (SDL3 still loaded?)",
                        )
                    }
                }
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
