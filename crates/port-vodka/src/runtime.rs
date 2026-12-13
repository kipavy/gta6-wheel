//! The 250 Hz loop wiring the wheel (or the fake wheel), the shifter, the gearbox hook, the virtual pad and
//! the force feedback. Runs on its own thread; the DirectInput `Wheel` is created and used only here.

use std::path::Path;
use std::time::{Duration, Instant};

use game_gta6_xbox_1021 as game;
use wheel_core::dinput::{Wheel, HWND as DiHwnd};
use wheel_core::pedals::MatrixTrust;
use wheel_core::settings::{Settings, Watcher};
use wheel_core::shaping::{self, to_input};
use wheel_core::shifter::Shifter;
use wheel_core::types::{GearCommand, GearMode, PadOut, ShifterOut};
use wheel_core::{ffb, log};
use windows_sys::Win32::Foundation::HWND;

use crate::autotest::{self, Pilot, Watch};
use crate::drive::{self, PlayClock, SpeedSource, Throttled};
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
            "research = 1: discovery logging on (vehicle entry dump and mass scan, steering every 250 ms while driving a \
             linked car; reads only)",
        );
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
    log_autotest(&user);
    apply_research(&user);
    log_speed_reduction(&user);
    let mut s = active(&user);
    let mut shifter = Shifter::new(s.default_mode);
    let mut wheel = Wheel::new();
    let mut fake = FakeWheel::new();
    let mut win = GameWindow { hwnd: None, next_search: Instant::now() };
    let mut was_focused = false;
    let mut was_in_car = false;
    let mut was_seat = None;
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
    // R13: the handbrake held last tick (hysteresis).
    let mut handbrake_held = false;
    // The vehicle's steering lock, told once per reading.
    let mut lock_news = drive::LockNews::default();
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
            // Another vehicle (or none): its matrix speed is trusted until the gearbox disagrees.
            trust.reset();
            told_handbrake = false;
            handbrake_held = false;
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

        let user_input = raw.map(|r| to_input(&r, &s));
        // The vehicle's steering lock (real wheel only; read by the game crate's poller): None keeps the phase-1
        // mapping (steer_lock_deg).
        let raw_lock = if in_car && !user.fake_wheel { game::player_steer_lock() } else { None };
        let vehicle_steer = raw_lock.and_then(|r| shaping::vehicle_steer(Some(r), None, &s).map(|(v, u)| (r, v, u)));
        for l in lock_news.update(vehicle_steer, s.wheel_range_deg) {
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
            if out.ended && user.fake_wheel {
                // The keys as they are now (no gear key held: the H-gate in neutral, as the pilot left the car), not a
                // gear latched before the test, nor the game's automatic (run 7b: R shown 12 ms after the pilot let go).
                fake.release_latch();
            }
            out.controls
        } else {
            None
        };

        let pad = match user_input {
            Some(user_in) => {
                let mut out = shifter.update(&user_in, &s);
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
                    None => (user_in, if user.fake_wheel { fake.gear_command(out.command) } else { out.command }),
                };
                // The vehicle's own speed, unless the gearbox clearly disagrees (then the gearbox estimate).
                if let Some(c) = car {
                    let now_ms = started.elapsed().as_millis() as u64;
                    let matrix_kmh = motion.map(|m| m.0);
                    if trust.update(matrix_kmh, c.gear, c.speed_fraction, c.idle_fraction, now_ms) == Some(false) {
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
                let d = drive::drive_pad(&drive::Driving {
                    input: &input,
                    s: &s,
                    out: &out,
                    command,
                    in_car,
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
                handbrake_held = d.handbrake;
                if d.handbrake && !told_handbrake {
                    told_handbrake = true;
                    log::line("pedals: holding with the handbrake at a stop (R13)");
                }
                game::set_driver(d.game_lt, d.finder_rt, command, out.clutch_disengaged, matrix.map(|m| m.0));
                d.pad
            }
            None => {
                handbrake_held = false;
                game::set_driver(0.0, 0.0, GearCommand::Automatic, false, None);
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
                // The end stop past the game's full lock (the driver's own wheel angle).
                c.past_lock_deg = match (steer, user_input) {
                    (Some(v), Some(i)) => shaping::past_lock_deg(shaping::wheel_deg(&i, &s), v, s.wheel_range_deg),
                    _ => 0.0,
                };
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
