//! Ini settings: parsing with defaults and warnings, default ini text, live-reload watcher.
use crate::log;
use crate::types::GearMode;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
    Rx,
    Ry,
    Rz,
    Slider0,
    Slider1,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisMap {
    pub axis: Axis,
    pub invert: bool,
}

/// How the wheel reaches VODKA's pads (`input_path`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPath {
    /// SDL3 wrapper installed and VODKA left on SDL3; the XInput hooks stay as the fallback when VODKA uses XInput.
    Auto,
    /// The SDL3 wrapper only (no XInput hooks).
    Sdl,
    /// Phase 1: VODKA forced onto XInput (`LARP_SDL_PATH` pointed at an empty folder), XInput hooks only.
    Xinput,
}

/// The menu's language (`language`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// The Windows display language: French or Russian if it is one of them, else English.
    Auto,
    Fr,
    En,
    Ru,
}

/// `indicator_neutral = release`: a stalk with no button at its centre, only the side's button let go.
pub const INDICATOR_RELEASE: u8 = 255;

/// Value ranges shared by the parser and the in-game menu (one definition each).
pub const WHEEL_RANGE_DEG: (f32, f32) = (90.0, 2520.0);
pub const STEER_RATIO: (f32, f32) = (0.0, 40.0);
pub const IMPACT_STRENGTH: (f32, f32) = (-1.0, 1.0);
pub const AUTODRIVE_FOLLOW_STRENGTH: (f32, f32) = (0.0, 1.0);
/// `road_feel`: 0 (off, exactly as before) to 2 (twice the default).
pub const ROAD_FEEL: (f32, f32) = (0.0, 2.0);
/// The force-feedback percentages (`spring`, `damper`, `rumble`, ...): 0..=PCT_MAX.
pub const PCT_MAX: u32 = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub device: String,
    pub wheel_range_deg: f32,
    pub steer_lock_deg: f32,
    pub anti_deadzone: f32,
    pub center_deadband_deg: f32,
    /// Per-vehicle lock: wheel degrees (each side) per degree of the game's steering lock; 0 = off (phase 1).
    pub steer_ratio: f32,
    /// The ratio for vehicles of `heavy_kg` and more (used once vehicle mass is read).
    pub steer_ratio_heavy: f32,
    /// The mass (kg) from which `steer_ratio_heavy` applies (used once vehicle mass is read).
    pub heavy_kg: f32,
    /// The steering lock (degrees) used when the game's reading is out of range.
    pub steer_lock_default_deg: f32,
    /// 1: the game's speed-sensitive steering reduction stays stock; 0: removed for the player's car (not active yet).
    pub speed_steer_reduction: bool,
    /// Direct steering (on by default): the road wheels follow the wheel exactly, set where the game turns its steering
    /// into wheel angles (no game smoothing or speed-sensitive reduction). The hook is installed at start only.
    pub steer_direct: bool,
    /// The steering wheel drawn in the cabin turns with the real wheel, degree for degree (on by default). The hook is
    /// installed at start only; turning it off applies at once.
    pub wheel_anim: bool,
    pub axis_steer: AxisMap,
    pub axis_gas: AxisMap,
    pub axis_brake: AxisMap,
    pub axis_clutch: AxisMap,
    /// The opened wheel's built-in pedal axes may be written in, once, over untouched defaults ([`crate::profiles`]).
    pub wheel_profile: bool,
    /// The device the pedals, the H-shifter's positions and the handbrake are read from; empty = the wheel.
    pub pedals_device: String,
    pub shifter_device: String,
    pub handbrake_device: String,
    /// The handbrake lever's axis (None = no axis) and the travel from which it is pulled.
    pub axis_handbrake: AxisMap,
    pub handbrake_threshold: f32,
    /// The handbrake's button on `handbrake_device` (0 = none).
    pub handbrake_button: u8,
    /// The turn signals' stalk on a device of its own (empty = the wheel, whose left and right are in `buttons`), its
    /// left and right buttons there (0 = none), and the button of its centre position: with one, the stalk stays in
    /// place and moving it turns the game's signal on and off ([`crate::indicators`]). 0 = none: held as pressed.
    pub indicator_device: String,
    pub indicator_left: u8,
    pub indicator_right: u8,
    pub indicator_neutral: u8,
    pub pedal_deadzone: f32,
    /// The throttle pedal's travel that counts as full throttle, %.
    pub full_throttle: u32,
    pub clutch_threshold: f32,
    /// Buttons for R,1..6; 0 = none.
    pub shifter: [u8; 7],
    pub paddle_up: u8,
    pub paddle_down: u8,
    pub mode_combo: Vec<u8>,
    pub default_mode: GearMode,
    pub require_clutch: bool,
    /// H-pattern: letting the clutch out without enough throttle, or braking to a stop in gear, stalls the engine.
    pub stall: bool,
    /// Manual modes: the car rolls freely in neutral or with the clutch in (the game brakes it otherwise).
    pub freewheel: bool,
    /// H-pattern: 1st and reverse creep at idle when the clutch is let out slowly.
    pub creep: bool,
    /// Picking up a gamepad pauses the wheel; touching the wheel takes over again.
    pub pad_takeover: bool,
    /// The real pads' left stick and triggers are muted while the wheel drives; 0 = they reach the game too (pedals
    /// merged into a virtual pad by another program), and no pad ever pauses the wheel.
    pub pad_mute: bool,
    /// Driving assists (cruise, limiter and launch on but inert until a button is bound; the rest off), and the wheel buttons of those that need one (0 = none).
    pub cruise_control: bool,
    pub cruise_button: u8,
    pub speed_limiter: bool,
    pub limiter_button: u8,
    pub launch_control: bool,
    pub launch_button: u8,
    pub auto_blip: bool,
    pub ignition_cut: bool,
    /// Counter-steer added in a slide, 0..100.
    pub drift_assist: u32,
    /// The clutch slips progressively around the bite point instead of switching at `clutch_threshold`.
    pub clutch_bite: bool,
    /// The middle of the bite zone and its width, % of the pedal's travel.
    pub clutch_bite_point: u32,
    pub clutch_bite_width: u32,
    /// H-pattern: a gear entered without the clutch grinds and stays out.
    pub gear_grind: bool,
    /// Wheel button -> XInput bit.
    pub buttons: Vec<(u8, u16)>,
    pub ffb: bool,
    pub spring: u32,
    pub spring_speed: u32,
    pub damper: u32,
    pub rumble: u32,
    /// The forces fade in over a second when the wheel is taken.
    pub ffb_fade_in: bool,
    /// The constant force is cut for 2 s when it spins the rim away from the centre.
    pub ffb_guard: bool,
    /// The constant force turned round, for a device that plays it backwards.
    pub ffb_invert: bool,
    /// 0..40 (%): the constant force's smallest size, for belt and gear wheels that swallow small forces; 0 = off.
    pub min_force: u32,
    /// The strongest constant forces are compressed into the room left instead of clipped.
    pub soft_clip: bool,
    /// ABS pulse under hard braking at speed, 0..100.
    pub abs_feel: u32,
    /// A short kick when a gear engages, 0..100.
    pub shift_feel: u32,
    /// The engine's vibration with the revs, 0..100.
    pub engine_feel: u32,
    /// A shudder before the engine stalls and the starter when it is restarted, 0..100.
    pub stall_feel: u32,
    /// A light wheel while a car is in the air and a thump when it lands, 0..100.
    pub air_feel: u32,
    /// Driving-feel preset: scales the force feedback and the steering ratio above and below, at run time only.
    pub feel_preset: crate::preset::FeelPreset,
    /// The spring and damper grow with the vehicle's mass (real wheel, once the mass is read); 0 = off (as before).
    pub weight_by_mass: bool,
    /// The largest mass weight factor (1..4).
    pub weight_max: f32,
    /// Directional impacts (real wheel): a short kick the way the car is shoved; 0 = off (FFB as before).
    pub impacts: bool,
    /// The kick's strength (-1..1 of the wheel's maximum force; negative: the other way round).
    pub impact_strength: f32,
    /// The acceleration (g, in the car's frame, over the timing noise) that counts as an impact (1..20).
    pub impact_threshold_g: f32,
    /// The front/rear threshold (g, 1..30; higher: a change of the game's speed reads as a front/rear change).
    pub impact_threshold_long_g: f32,
    /// The jolts are also felt as a passenger of a car (the wheel does not follow the road); 0 = driver only.
    pub passenger_impacts: bool,
    /// The game's auto-drive is handled (steering neutral, the game's gears, the follow); 0 = ignored entirely.
    pub autodrive: bool,
    /// During the game's auto-drive the wheel turns by itself to follow the car (real wheel; fake wheel: logged).
    pub autodrive_follow: bool,
    /// The follow's largest force (0..1 of the wheel's full force).
    pub autodrive_follow_strength: f32,
    /// Tyre feel (0..100): the front tyres' self-aligning torque takes over from the speed spring with speed.
    pub tyre_feel: u32,
    /// Surface feel (0..100): a road texture off the road (grass, dirt).
    pub surface_feel: u32,
    /// Damage feel (0..100): a flat tyre's pull and vibration.
    pub damage_feel: u32,
    /// Road feel (0..2, 1 = 100%): bumps and kerbs from the game's suspension, and the per-surface grain (issue #1);
    /// 0 = exactly as before.
    pub road_feel: f32,
    /// Rain, puddles and water through the wheel, 0..100.
    pub weather_feel: u32,
    /// The wheel steers boats.
    pub boats: bool,
    /// Waves, slams and scraping through the wheel in a boat, 0..100.
    pub boat_feel: u32,
    /// The driving HUD (off by default), and its speed in mph instead of km/h.
    pub hud: bool,
    pub hud_mph: bool,
    /// Rev shift LEDs on supported Logitech and MOZA wheels (off by default).
    pub shift_leds: bool,
    pub probe: bool,
    pub probe_env: bool,
    pub fake_wheel: bool,
    /// Fake-wheel mode: the key (Windows virtual-key code) that cycles the gear mode.
    pub fake_mode_key: u8,
    /// How the wheel reaches VODKA's pads (read at start only).
    pub input_path: InputPath,
    /// Deprecated (phase 1): `keep_sdl = 1` meant "do not force VODKA onto XInput"; it now sets
    /// `input_path = auto`. Kept so the log can say so.
    pub keep_sdl: bool,
    /// The test pilot (development): `autotest_key` drives a short scripted test and logs PASS/FAIL per step.
    pub autotest: bool,
    /// The key (Windows virtual-key code) that starts the test pilot.
    pub autotest_key: u8,
    /// Discovery build (development): logs per-vehicle game data (steering lock, steering pipeline, velocity, mass
    /// scan) while driving. Reads only.
    pub research: bool,
    /// With `research = 1`: the key (Windows virtual-key code) that writes a step marker (`mark: <n>`) to the logs.
    /// Not in the default ini (development only).
    pub mark_key: u8,
    /// The key (Windows virtual-key code) that opens and closes the in-game menu.
    pub menu_key: u8,
    /// Wheel buttons pressed together that open and close the menu (empty = none).
    pub menu_combo: Vec<u8>,
    /// The menu's language.
    pub language: Language,
}

const fn am(axis: Axis) -> AxisMap {
    AxisMap { axis, invert: false }
}

/// Built-in defaults; must stay in sync with `DEFAULT_INI` (a test checks it).
fn builtin() -> Settings {
    Settings {
        device: String::new(),
        wheel_range_deg: 900.0,
        steer_lock_deg: 225.0,
        anti_deadzone: 0.20,
        center_deadband_deg: 0.5,
        steer_ratio: 15.0,
        steer_ratio_heavy: 22.0,
        heavy_kg: 3500.0,
        steer_lock_default_deg: 40.0,
        speed_steer_reduction: true,
        steer_direct: true,
        wheel_anim: true,
        axis_steer: am(Axis::X),
        axis_gas: am(Axis::Y),
        axis_brake: am(Axis::Rz),
        axis_clutch: am(Axis::Slider0),
        wheel_profile: true,
        pedals_device: String::new(),
        shifter_device: String::new(),
        handbrake_device: String::new(),
        axis_handbrake: am(Axis::None),
        handbrake_threshold: 0.5,
        handbrake_button: 0,
        indicator_device: String::new(),
        indicator_left: 0,
        indicator_right: 0,
        indicator_neutral: 0,
        pedal_deadzone: 0.03,
        full_throttle: 90,
        clutch_threshold: 0.6,
        shifter: [0; 7],
        paddle_up: 0,
        paddle_down: 0,
        mode_combo: Vec::new(),
        default_mode: GearMode::HPattern,
        require_clutch: false,
        stall: true,
        freewheel: true,
        creep: true,
        pad_takeover: true,
        pad_mute: true,
        cruise_control: true,
        cruise_button: 0,
        speed_limiter: true,
        limiter_button: 0,
        launch_control: true,
        launch_button: 0,
        auto_blip: false,
        ignition_cut: false,
        drift_assist: 0,
        clutch_bite: false,
        clutch_bite_point: 45,
        clutch_bite_width: 25,
        gear_grind: false,
        buttons: Vec::new(),
        ffb: true,
        spring: 30,
        spring_speed: 40,
        damper: 15,
        rumble: 50,
        ffb_fade_in: true,
        ffb_guard: true,
        ffb_invert: false,
        min_force: 0,
        soft_clip: true,
        abs_feel: 40,
        shift_feel: 40,
        engine_feel: 15,
        stall_feel: 50,
        air_feel: 60,
        feel_preset: crate::preset::FeelPreset::Off,
        weight_by_mass: true,
        weight_max: 2.0,
        impacts: true,
        impact_strength: 0.7,
        impact_threshold_g: 2.5,
        impact_threshold_long_g: 4.0,
        passenger_impacts: true,
        autodrive: true,
        autodrive_follow: true,
        autodrive_follow_strength: 0.3,
        tyre_feel: 60,
        surface_feel: 50,
        damage_feel: 60,
        road_feel: 1.0,
        weather_feel: 60,
        boats: true,
        boat_feel: 60,
        hud: false,
        hud_mph: false,
        shift_leds: false,
        probe: false,
        probe_env: false,
        fake_wheel: false,
        fake_mode_key: VK_INSERT,
        input_path: InputPath::Auto,
        keep_sdl: false,
        autotest: false,
        autotest_key: VK_DELETE,
        research: false,
        mark_key: VK_END,
        menu_key: VK_HOME,
        menu_combo: Vec::new(),
        language: Language::Auto,
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings::parse(Settings::DEFAULT_INI).0
    }
}

fn parse_axis(v: &str) -> Result<AxisMap, String> {
    let (name, invert) = match v.strip_suffix('-') {
        Some(n) => (n.trim(), true),
        None => (v, false),
    };
    let axis = match name.to_ascii_lowercase().as_str() {
        "x" => Axis::X,
        "y" => Axis::Y,
        "z" => Axis::Z,
        "rx" => Axis::Rx,
        "ry" => Axis::Ry,
        "rz" => Axis::Rz,
        "slider0" => Axis::Slider0,
        "slider1" => Axis::Slider1,
        "none" => Axis::None,
        _ => return Err("expected X, Y, Z, Rx, Ry, Rz, Slider0, Slider1 or None (trailing - to invert)".into()),
    };
    Ok(AxisMap { axis, invert })
}

fn parse_f32(v: &str, lo: f32, hi: f32) -> Result<f32, String> {
    match v.parse::<f32>() {
        Ok(f) if (lo..=hi).contains(&f) => Ok(f),
        _ => Err(format!("expected a number between {lo} and {hi}")),
    }
}

fn parse_pct(v: &str) -> Result<u32, String> {
    match v.parse::<u32>() {
        Ok(n) if n <= PCT_MAX => Ok(n),
        _ => Err("expected an integer between 0 and 100".into()),
    }
}

fn parse_bool(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err("expected 0 or 1".into()),
    }
}

fn parse_u8(v: &str) -> Result<u8, String> {
    v.parse::<u8>().map_err(|_| "expected a button number (0..255)".to_string())
}

fn parse_u8_list(v: &str) -> Result<Vec<u8>, String> {
    if v.is_empty() {
        return Ok(Vec::new());
    }
    v.split(',').map(|p| parse_u8(p.trim())).collect()
}

fn parse_mode(v: &str) -> Result<GearMode, String> {
    match v.to_ascii_lowercase().as_str() {
        "automatic" => Ok(GearMode::Automatic),
        "sequential" => Ok(GearMode::Sequential),
        "hpattern" => Ok(GearMode::HPattern),
        _ => Err("expected automatic, sequential or hpattern".into()),
    }
}

fn xinput_bit(name: &str) -> Option<u16> {
    Some(match name.to_ascii_uppercase().as_str() {
        "A" => 0x1000,
        "B" => 0x2000,
        "X" => 0x4000,
        "Y" => 0x8000,
        "LB" => 0x0100,
        "RB" => 0x0200,
        "L3" => 0x0040,
        "R3" => 0x0080,
        "UP" => 0x0001,
        "DOWN" => 0x0002,
        "LEFT" => 0x0004,
        "RIGHT" => 0x0008,
        "MENU" => 0x0010,
        "VIEW" => 0x0020,
        _ => return None,
    })
}

fn parse_buttons(v: &str) -> Result<Vec<(u8, u16)>, String> {
    if v.is_empty() {
        return Ok(Vec::new());
    }
    v.split(',')
        .map(|p| {
            let (n, name) = p.split_once('=').ok_or("expected n=NAME pairs, e.g. 1=A,2=B")?;
            let n = parse_u8(n.trim())?;
            let bit = xinput_bit(name.trim()).ok_or_else(|| format!("unknown button name '{}'", name.trim()))?;
            Ok((n, bit))
        })
        .collect()
}

/// Windows virtual-key code of Insert, the fake wheel's default gear-mode key.
pub const VK_INSERT: u8 = 0x2D;
/// Windows virtual-key code of Delete, the test pilot's default key: bound by none of VODKA (F5-F10, `[`, `]`;
/// Delete only clears a binding inside its rebind menu), Kerosene under VODKA (F2, F3, F4, F11, F12; Home, End,
/// F1, F5, F8 on other runtimes) or ViceHook (`~`, Insert). F7, suggested first, is VODKA's first-person view.
pub const VK_DELETE: u8 = 0x2E;
/// Windows virtual-key code of Home, the menu's default key (not F7: VODKA's first-person view).
pub const VK_HOME: u8 = 0x24;
/// Windows virtual-key code of End, the research build's default step-marker key (`mark_key`): Insert, Delete and Home
/// are taken (fake wheel, test pilot, menu) and VODKA binds F5-F10.
pub const VK_END: u8 = 0x23;

/// A key name for `fake_mode_key`, `autotest_key`, `menu_key` and `mark_key`: its Windows virtual-key code.
pub fn parse_key(v: &str) -> Result<u8, String> {
    let name = v.to_ascii_lowercase();
    let vk = match name.as_str() {
        "insert" => VK_INSERT,
        "home" => 0x24,
        "end" => 0x23,
        "delete" => VK_DELETE,
        "pause" => 0x13,
        _ => match name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            Some(n @ 1..=12) => 0x70 + n - 1,
            _ => return Err("expected Insert, Home, End, Delete, Pause or F1..F12".into()),
        },
    };
    Ok(vk)
}

fn parse_language(v: &str) -> Result<Language, String> {
    match v.to_ascii_lowercase().as_str() {
        "auto" => Ok(Language::Auto),
        "fr" => Ok(Language::Fr),
        "en" => Ok(Language::En),
        "ru" => Ok(Language::Ru),
        _ => Err("expected auto, fr, en or ru".into()),
    }
}

fn parse_neutral(v: &str) -> Result<u8, String> {
    if v.eq_ignore_ascii_case("release") {
        return Ok(INDICATOR_RELEASE);
    }
    parse_u8(v).map_err(|_| "expected a button number, 0 or release".to_string())
}

fn parse_input_path(v: &str) -> Result<InputPath, String> {
    match v.to_ascii_lowercase().as_str() {
        "auto" => Ok(InputPath::Auto),
        "sdl" => Ok(InputPath::Sdl),
        "xinput" => Ok(InputPath::Xinput),
        _ => Err("expected auto, sdl or xinput".into()),
    }
}

fn parse_shifter(v: &str) -> Result<[u8; 7], String> {
    let list = parse_u8_list(v)?;
    <[u8; 7]>::try_from(list).map_err(|_| "expected 7 comma-separated button numbers (R,1..6)".to_string())
}

fn apply(s: &mut Settings, key: &str, v: &str) -> Result<(), String> {
    match key {
        "device" => s.device = v.to_string(),
        "wheel_range_deg" => s.wheel_range_deg = parse_f32(v, WHEEL_RANGE_DEG.0, WHEEL_RANGE_DEG.1)?,
        "steer_lock_deg" => s.steer_lock_deg = parse_f32(v, 10.0, 1260.0)?,
        "anti_deadzone" => s.anti_deadzone = parse_f32(v, 0.0, 0.6)?,
        "center_deadband_deg" => s.center_deadband_deg = parse_f32(v, 0.0, 5.0)?,
        "steer_ratio" => s.steer_ratio = parse_f32(v, STEER_RATIO.0, STEER_RATIO.1)?,
        "steer_ratio_heavy" => s.steer_ratio_heavy = parse_f32(v, 1.0, 40.0)?,
        "heavy_kg" => s.heavy_kg = parse_f32(v, 500.0, 100_000.0)?,
        "steer_lock_default_deg" => s.steer_lock_default_deg = parse_f32(v, 10.0, 80.0)?,
        "speed_steer_reduction" => s.speed_steer_reduction = parse_bool(v)?,
        "steer_direct" => s.steer_direct = parse_bool(v)?,
        "wheel_anim" => s.wheel_anim = parse_bool(v)?,
        "steer" => s.axis_steer = parse_axis(v)?,
        "gas" => s.axis_gas = parse_axis(v)?,
        "brake" => s.axis_brake = parse_axis(v)?,
        "clutch" => s.axis_clutch = parse_axis(v)?,
        "wheel_profile" => s.wheel_profile = parse_bool(v)?,
        "pedals_device" => s.pedals_device = v.to_string(),
        "shifter_device" => s.shifter_device = v.to_string(),
        "handbrake_device" => s.handbrake_device = v.to_string(),
        "handbrake" => s.axis_handbrake = parse_axis(v)?,
        "handbrake_threshold" => s.handbrake_threshold = parse_f32(v, 0.1, 0.95)?,
        "handbrake_button" => s.handbrake_button = parse_u8(v)?,
        "indicator_device" => s.indicator_device = v.to_string(),
        "indicator_left" => s.indicator_left = parse_u8(v)?,
        "indicator_right" => s.indicator_right = parse_u8(v)?,
        "indicator_neutral" => s.indicator_neutral = parse_neutral(v)?,
        "pedal_deadzone" => s.pedal_deadzone = parse_f32(v, 0.0, 0.3)?,
        "full_throttle" => s.full_throttle = parse_f32(v, 50.0, 100.0)?.round() as u32,
        "clutch_threshold" => s.clutch_threshold = parse_f32(v, 0.1, 0.95)?,
        "shifter" => s.shifter = parse_shifter(v)?,
        "paddle_up" => s.paddle_up = parse_u8(v)?,
        "paddle_down" => s.paddle_down = parse_u8(v)?,
        "mode_combo" => s.mode_combo = parse_u8_list(v)?,
        "default_mode" => s.default_mode = parse_mode(v)?,
        "require_clutch" => s.require_clutch = parse_bool(v)?,
        "stall" => s.stall = parse_bool(v)?,
        "freewheel" => s.freewheel = parse_bool(v)?,
        "creep" => s.creep = parse_bool(v)?,
        "cruise_control" => s.cruise_control = parse_bool(v)?,
        "cruise_button" => s.cruise_button = parse_u8(v)?,
        "speed_limiter" => s.speed_limiter = parse_bool(v)?,
        "limiter_button" => s.limiter_button = parse_u8(v)?,
        "launch_control" => s.launch_control = parse_bool(v)?,
        "launch_button" => s.launch_button = parse_u8(v)?,
        "auto_blip" => s.auto_blip = parse_bool(v)?,
        "ignition_cut" => s.ignition_cut = parse_bool(v)?,
        "drift_assist" => s.drift_assist = parse_pct(v)?,
        "clutch_bite" => s.clutch_bite = parse_bool(v)?,
        "clutch_bite_point" => s.clutch_bite_point = parse_f32(v, 10.0, 90.0)?.round() as u32,
        "clutch_bite_width" => s.clutch_bite_width = parse_f32(v, 5.0, 80.0)?.round() as u32,
        "gear_grind" => s.gear_grind = parse_bool(v)?,
        "buttons" => s.buttons = parse_buttons(v)?,
        "pad_takeover" => s.pad_takeover = parse_bool(v)?,
        "pad_mute" => s.pad_mute = parse_bool(v)?,
        "ffb" => s.ffb = parse_bool(v)?,
        "spring" => s.spring = parse_pct(v)?,
        "spring_speed" => s.spring_speed = parse_pct(v)?,
        "damper" => s.damper = parse_pct(v)?,
        "rumble" => s.rumble = parse_pct(v)?,
        "ffb_fade_in" => s.ffb_fade_in = parse_bool(v)?,
        "ffb_guard" => s.ffb_guard = parse_bool(v)?,
        "ffb_invert" => s.ffb_invert = parse_bool(v)?,
        "min_force" => s.min_force = parse_f32(v, 0.0, 40.0)?.round() as u32,
        "soft_clip" => s.soft_clip = parse_bool(v)?,
        "abs_feel" => s.abs_feel = parse_pct(v)?,
        "shift_feel" => s.shift_feel = parse_pct(v)?,
        "engine_feel" => s.engine_feel = parse_pct(v)?,
        "stall_feel" => s.stall_feel = parse_pct(v)?,
        "air_feel" => s.air_feel = parse_pct(v)?,
        "feel_preset" => s.feel_preset = crate::preset::FeelPreset::parse(v)?,
        "weight_by_mass" => s.weight_by_mass = parse_bool(v)?,
        "weight_max" => s.weight_max = parse_f32(v, 1.0, 4.0)?,
        "impacts" => s.impacts = parse_bool(v)?,
        "impact_strength" => s.impact_strength = parse_f32(v, IMPACT_STRENGTH.0, IMPACT_STRENGTH.1)?,
        "impact_threshold_g" => s.impact_threshold_g = parse_f32(v, 1.0, 20.0)?,
        "impact_threshold_long_g" => s.impact_threshold_long_g = parse_f32(v, 1.0, 30.0)?,
        "passenger_impacts" => s.passenger_impacts = parse_bool(v)?,
        "autodrive" => s.autodrive = parse_bool(v)?,
        "autodrive_follow" => s.autodrive_follow = parse_bool(v)?,
        "autodrive_follow_strength" => {
            s.autodrive_follow_strength = parse_f32(v, AUTODRIVE_FOLLOW_STRENGTH.0, AUTODRIVE_FOLLOW_STRENGTH.1)?
        }
        "tyre_feel" => s.tyre_feel = parse_pct(v)?,
        "surface_feel" => s.surface_feel = parse_pct(v)?,
        "damage_feel" => s.damage_feel = parse_pct(v)?,
        "road_feel" => s.road_feel = parse_f32(v, ROAD_FEEL.0, ROAD_FEEL.1)?,
        "boats" => s.boats = parse_bool(v)?,
        "boat_feel" => s.boat_feel = parse_f32(v, 0.0, PCT_MAX as f32)?.round() as u32,
        "weather_feel" => {
            let p = parse_f32(v, 0.0, PCT_MAX as f32)?;
            s.weather_feel = p.round() as u32;
        }
        "hud" => s.hud = parse_bool(v)?,
        "hud_mph" => s.hud_mph = parse_bool(v)?,
        "shift_leds" => s.shift_leds = parse_bool(v)?,
        "probe" => s.probe = parse_bool(v)?,
        "probe_env" => s.probe_env = parse_bool(v)?,
        "fake_wheel" => s.fake_wheel = parse_bool(v)?,
        "fake_mode_key" => s.fake_mode_key = parse_key(v)?,
        "input_path" => s.input_path = parse_input_path(v)?,
        // Deprecated: 1 (do not force XInput) is input_path = auto; 0 (phase 1's default line) changes nothing.
        "keep_sdl" => {
            s.keep_sdl = parse_bool(v)?;
            if s.keep_sdl {
                s.input_path = InputPath::Auto;
            }
        }
        "autotest" => s.autotest = parse_bool(v)?,
        "autotest_key" => s.autotest_key = parse_key(v)?,
        "research" => s.research = parse_bool(v)?,
        "mark_key" => s.mark_key = parse_key(v)?,
        "menu_key" => s.menu_key = parse_key(v)?,
        "menu_combo" => s.menu_combo = parse_u8_list(v)?,
        "language" => s.language = parse_language(v)?,
        _ => return Err("unknown key".into()),
    }
    Ok(())
}

impl Settings {
    /// Parse ini text. Bad lines/values keep the default and produce one warning each.
    pub fn parse(text: &str) -> (Settings, Vec<String>) {
        let mut s = builtin();
        let mut warnings = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let l = raw.trim().trim_start_matches('\u{feff}');
            if l.is_empty() || l.starts_with('#') || l.starts_with(';') || (l.starts_with('[') && l.ends_with(']')) {
                continue;
            }
            let n = i + 1;
            let Some((k, v)) = l.split_once('=') else {
                warnings.push(format!("ini line {n}: not 'key = value': {l}"));
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            if let Err(e) = apply(&mut s, &key, v.trim()) {
                warnings.push(format!("ini line {n}: {key} = {}: {e} (keeping default)", v.trim()));
            }
        }
        (s, warnings)
    }

    /// Sets one key as the ini line `key = value` would (same parsing, same ranges); an error leaves it unchanged.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        apply(self, &key.trim().to_ascii_lowercase(), value.trim())
    }

    pub const DEFAULT_INI: &'static str = "\
# GTA VI wheel mod settings. Changes apply live (checked every 500 ms).
# Invalid values keep the default and are reported in gta6_wheel.log.

[wheel]
# Device name (substring); empty = first force-feedback device that is not an Xbox pad.
device =
wheel_range_deg = 900
steer_lock_deg = 225
# 0..0.6 : skips the game's steering dead zone
anti_deadzone = 0.20
# 0..5 : wheel degrees around the centre that send no steering (hides encoder noise)
center_deadband_deg = 0.5
# Per-vehicle steering lock (real wheel): the game's full lock comes at (vehicle lock x steer_ratio) wheel degrees
# each side, as in real cars, at least 90 and at most half of wheel_range_deg; past it the wheel saturates and the force feedback
# stiffens (end stop). 0..40, 0 = off (steer_lock_deg for every vehicle, as before). In a car with a link and no valid lock (unreadable or out of range)
# steer_lock_default_deg applies; steer_lock_deg stays for steer_ratio = 0 and for no linked car.
steer_ratio = 15
# 1..40 and 500..100000 kg: the ratio for vehicles of heavy_kg and more (real wheel, once the vehicle's mass is
# read; until then steer_ratio)
steer_ratio_heavy = 22
heavy_kg = 3500
# 10..80 : the lock (degrees) used when the game's reading is out of range
steer_lock_default_deg = 40
# 1: the game's own speed-sensitive steering reduction stays. 0: removed for your car only (not active yet in this
# build: accepted, logged, no effect)
speed_steer_reduction = 1
# 1 (default) = the road wheels follow the wheel exactly (no game smoothing or speed-sensitive steering
# reduction), with the per-vehicle lock (steer_ratio > 0). 0 = the game's own steering (softer at high speed). Read at
# start: restart the game after changing it.
steer_direct = 1
# 1 (default) = the steering wheel drawn in the cabin turns with your wheel, degree for degree (a 900-degree wheel: up
# to 450 each way). 0 = the game's own animation (it turns much less). Turning it on needs a game restart.
wheel_anim = 1

[pedals]
# Axes: X Y Z Rx Ry Rz Slider0 Slider1 None; trailing - inverts (e.g. Rz-)
steer = X
gas = Y
brake = Rz
clutch = Slider0
# 1: a wheel the mod knows (Logitech G920) gets its own gas, brake and clutch axes written above the first time it is
# found, only while steer, gas, brake and clutch are still the defaults; this line then turns to 0. 0 = never.
wheel_profile = 1
# 0..0.3
pedal_deadzone = 0.03
# 50..100: the throttle pedal's travel (%) that counts as full throttle. The game's turbos build boost only at exactly
# full throttle, and many pedals stop just short of it. 100 = the whole travel.
full_throttle = 90
# 0.1..0.95
clutch_threshold = 0.6

[devices]
# Pedals, an H-shifter or a handbrake plugged in on their own USB port: the device's name (part of it is enough) or
# VID_xxxx&PID_xxxx; empty = the wheel itself. probe = 1 lists the connected devices in gta6_wheel.log.
# pedals_device: gas, brake and clutch above are read from it. shifter_device: the shifter buttons below are read from
# it (paddles and every other button stay on the wheel).
pedals_device =
shifter_device =
handbrake_device =
# The handbrake lever: its axis (same names as above, None = no axis) and how far it must be pulled (0.1..0.95), and/or
# a button on handbrake_device (0 = none). Pulled = the game's handbrake (pad A).
handbrake = None
handbrake_threshold = 0.5
handbrake_button = 0
# A turn-signal stalk on its own USB port: its device (as above) and its left and right buttons there (0 = none).
# Empty device = the wheel, whose signals are the LEFT and RIGHT of buttons= below.
# indicator_neutral: for a stalk that stays in place, the button of its centre position, or release if it has none (the
# side's button is just let go). Moving the stalk then turns the game's signal on, and off again at the centre.
# 0 = a stalk that springs back: each push is a press.
indicator_device =
indicator_left = 0
indicator_right = 0
indicator_neutral = 0

[gearbox]
# Wheel buttons for R,1,2,3,4,5,6 (0 = none)
shifter = 0,0,0,0,0,0,0
paddle_up = 0
paddle_down = 0
# Buttons pressed together to cycle gear mode (empty = off)
mode_combo =
# automatic | sequential | hpattern
default_mode = hpattern
require_clutch = 0
# stall = 1 (H-pattern only): the engine stalls if you let the clutch out without enough throttle or brake to a
# stop in gear. To restart: clutch in (or neutral) and a touch of throttle.
stall = 1
# freewheel = 1 (manual modes): in neutral or with the clutch in, the car rolls freely, down a slope too.
freewheel = 1
# creep = 1 (H-pattern only): let the clutch out slowly in 1st or reverse and the car creeps at idle; let it out
# at once and the engine stalls.
creep = 1
# clutch_bite = 1: the clutch slips progressively around the bite point (manual modes) instead of switching at
# clutch_threshold. clutch_bite_point 10..90 is the middle of the slip zone and clutch_bite_width 5..80 its width, both
# in % of the pedal's travel (0 = pedal up).
clutch_bite = 0
clutch_bite_point = 45
clutch_bite_width = 25
# gear_grind = 1 (H-pattern only): a gear put in without the clutch grinds and stays out until the lever is back in
# neutral. (require_clutch waits silently and puts the gear in once you press the clutch.)
gear_grind = 0

[assists]
# Driving assists. Cruise control, the speed limiter and launch control are on but do nothing until you give them a
# wheel button (*_button); auto_blip, ignition_cut and drift_assist are off. They let go at once when you leave the seat, pause, leave the game window or
# the game's auto-drive takes over; the brake cancels cruise control, the speed limiter and launch control.
# cruise_control: press cruise_button from 20 km/h to hold the current speed; press again, brake or clutch to cancel.
cruise_control = 1
cruise_button = 0
# speed_limiter: press limiter_button to cap the throttle at the current speed (at least 30 km/h); again or brake: off.
speed_limiter = 1
limiter_button = 0
# launch_control: stopped in a forward gear, hold launch_button and the throttle: the drive is cut and the revs held;
# let go of the button with the throttle down to launch.
launch_control = 1
launch_button = 0
# auto_blip: a short throttle blip (drive cut meanwhile) on a downshift. ignition_cut: a short throttle cut on an
# upshift under power. Manual modes only.
auto_blip = 0
ignition_cut = 0
# 0..100 : counter-steer added by the mod when the rear slides (0 = off)
drift_assist = 0

[buttons]
# Wheel button -> pad button, e.g. 1=A,2=B (A B X Y LB RB L3 R3 UP DOWN LEFT RIGHT MENU VIEW)
buttons =

[input]
# How the wheel reaches the game's pad (read at start only):
# auto   = VODKA keeps SDL3 (every pad works, DualSense too); the wheel is an extra SDL gamepad while you drive and
#          your pads' left stick X and triggers (and left stick Y with a real wheel) are muted then. If VODKA ends up on XInput, the XInput hooks take over.
# sdl    = the SDL3 way only.
# xinput = as phase 1: VODKA forced onto XInput (pads only SDL3 sees, e.g. Switch Pro, are then not seen).
# (keep_sdl, from phase 1, is deprecated: keep_sdl = 1 means input_path = auto.)
input_path = auto
# 1 = picking up a gamepad (a trigger or the left stick) pauses the wheel: no steering, pedals or forces from it until
# you turn the wheel, press a pedal or a wheel button. 0 = the wheel keeps the car. A PlayStation pad read by VODKA
# itself is not seen by the mod and never pauses the wheel.
pad_takeover = 1
# 1 = your pads' left stick and triggers are muted while the wheel drives. 0 = they reach the game too, and no pad ever
# pauses the wheel (pad_takeover is ignored): for pedals merged into a virtual pad by another program. Assigning the
# pedals in the mod (pedals_device) is better when it works: the gearbox, the clutch and the stall need to see them.
pad_mute = 1

[ffb]
ffb = 1
# 0..100
spring = 30
spring_speed = 40
damper = 15
rumble = 50
# Safety (real wheel). ffb_fade_in = 1: the forces come in over one second when you take the wheel.
# ffb_guard = 1: if a strong force spins the wheel away from the centre and it keeps running, that force is cut for 2 s
# (logged; if it happens while driving straight, make impact_strength negative).
ffb_fade_in = 1
ffb_guard = 1
# ffb_invert = 1: turns the constant forces round (impacts, tyres, road, auto-drive follow), for a wheel that plays them
# backwards. min_force 0..40: lifts small constant forces to at least about this %, for belt and gear wheels that
# swallow them. soft_clip = 1: the strongest forces are compressed instead of clipped flat.
ffb_invert = 0
min_force = 0
soft_clip = 1
# Vibrations of the car itself, 0..100 each (0 = off). abs_feel: a pulse under hard braking above 30 km/h.
# shift_feel: a short kick when a gear engages. engine_feel: the engine, faster with the revs.
abs_feel = 40
shift_feel = 40
engine_feel = 15
# stall_feel 0..100: the wheel shudders as the engine lugs before a stall, and pulses with the starter on the restart.
# air_feel 0..100: a car in the air makes the wheel light (any value over 0), and landing gives a thump. 0 = off.
stall_feel = 50
air_feel = 60
# Driving feel: off | sport | drift | city | muscle | supercar | rally | suv. Scales your own spring, damper, tyre,
# road and vibration values and the steering ratio while selected; the values in this file are not changed.
feel_preset = off
# Heavier wheel by vehicle mass (real wheel): spring and damper x (mass / 1400 kg)^0.5, at least 0.6 and at most
# weight_max (1..4), still stronger when parked as above. Until the mass is read: x1. 0 = off.
weight_by_mass = 1
weight_max = 2
# Directional impacts (real wheel): when the car is shoved (side hit, rear-end, kerb) the wheel gives a short kick
# the way the car is shoved (hit on its left: kick to the right); a front or rear hit and a kerb a short
# back-and-forth. impact_strength -1..1 (negative: the other way round, if the kick goes toward the hit; a negative
# value, like an inverted steering axis, also reverses the tyre forces: if the wheel pushes away from centre while
# driving, make impact_strength negative);
# impact_threshold_g 1..20 (hard braking is about 1 g, cornering up to about 1.2 g). Each kick is logged with its
# g values (at most 2 a second). 0 = off.
impacts = 1
impact_strength = 0.7
impact_threshold_g = 2.5
# Front and rear hits need impact_threshold_long_g (1..30, about 1.6 x the above): a stutter or slow motion in the
# game reads as a front/rear change (a change of the frame cadence while each frame moves the car as far is ignored).
impact_threshold_long_g = 4
# The jolts are also felt as a passenger of a car (the wheel does not follow the road: no spring, no steering, the
# pedals and pads stock). 0 = driver only.
passenger_impacts = 1
# The game's auto-drive (cinematic camera, then hold Square (PS) / X (Xbox)): 1 = while it drives, no steering is sent
# (the pedals set its speed) and the game picks the gears; 0 = ignored entirely (the wheel drives as always).
autodrive = 1
# During auto-drive the wheel turns by itself to follow the car (a negative impact_strength also turns it round);
# taking back control hands it back to you (real wheel). autodrive_follow_strength 0..1: its largest force (share of
# the wheel's full force). 0 = the wheel is left alone.
autodrive_follow = 1
autodrive_follow_strength = 0.3
# Tyres and road (0..100; real wheel, while driving; fake wheel: computed and logged only). tyre_feel: the front
# tyres' self-aligning torque takes over from the speed spring with speed (lighter when the fronts slide); its
# direction follows impact_strength's sign and the steering axis invert: if the wheel pushes away from centre while
# driving, make impact_strength negative.
# surface_feel: a road texture off the road (grass, dirt). damage_feel: a flat tyre's pull and vibration, and the
# wheelspin rumble.
tyre_feel = 60
surface_feel = 50
damage_feel = 60
# road_feel 0..2 (1 = 100%): the road through the steering, from the game's suspension: a bump or a kerb under one
# front wheel is a short kick toward that side (left front: to the left), both fronts together a short thud; a light
# grain on asphalt and a grain per surface off the road (its strength from surface_feel). Nothing when stopped.
# 0 = exactly as before (the off-road texture only).
road_feel = 1
# weather_feel 0..100: a lighter wheel on a wet road, a tug and a shake through puddles and water (0 = off).
weather_feel = 60
# boats = 1: the wheel steers boats (throttle = ahead, brake = astern). 0: pad and keyboard only, as before.
boats = 1
# boat_feel 0..100: waves in the helm, a slam when the hull lands, a rumble when it scrapes the bottom (0 = off).
boat_feel = 60

[hud]
# hud = 1: a driving display over the game, bottom right, while you drive a car (hidden while the menu is open): gear,
# speed, revs with a shift light, the three pedals, the force sent to the wheel (red: clipping) and a G-meter.
hud = 0
# hud_mph = 1: the speed in mph instead of km/h.
hud_mph = 0

[leds]
# shift_leds = 1: the rev LEDs on the wheel follow the engine and flash when it is time to shift. Logitech G27, G29,
# G923 (PC / PlayStation model) and MOZA R3, R5, R9, R12, R16, R21 (close MOZA Pit House while playing: it holds the
# serial port the LEDs use). Other devices are never written to.
shift_leds = 0

[debug]
probe = 0
probe_env = 0
fake_wheel = 0
# Fake wheel: pad slot 0 (passed through while driving: LX steers, triggers = pedals, LB = clutch) + keyboard
# (gears: top-row or numpad 1-6, 0 neutral, 9 reverse). Key that cycles the gear mode (Insert Home End Delete
# Pause F1..F12)
fake_mode_key = Insert
# Test pilot (development): with autotest = 1, autotest_key (same key names), pressed while stopped (under
# 2 km/h) in the driver's seat of a car whose gearbox is taken over, on a straight empty road, drives a short
# scripted test (1st, 2nd, braking, neutral, reverse; steering held centred) and logs PASS/FAIL per step in
# gta6_wheel.log. Touching any pad, wheel or key aborts it.
autotest = 0
autotest_key = Delete
# Discovery build (development): with research = 1, logs per-vehicle game data while driving a car whose gearbox
# is linked (steering lock, steering and wheel angles every 250 ms, velocity, a mass scan at each entry) in
# gta6_wheel.log. Reads only; nothing is written to the game. Per-wheel tyre data goes to gta6_wheel-tyres.log;
# mark_key (End by default, same key names) or View + D-pad Up held 0.5 s writes a step marker to both logs.
research = 0

[menu]
# In-game settings menu, drawn over the game window. menu_key (same key names as fake_mode_key) opens and closes it,
# as do menu_combo (wheel buttons pressed together, like mode_combo; empty = none) and View + Menu held 0.5 s on an
# Xbox pad. Up/down choose, left/right change (hold to repeat), A or Enter toggles, the menu key or B closes (not
# Escape: the game gets it too). Each change is written to this file and applied like any edit.
menu_key = Home
menu_combo =
# The menu's language: auto (the Windows display language: French or Russian if it is one of them,
# else English) | fr | en | ru
language = auto
";
}

/// The ini text with `key`'s line set to `value`, in place: comments, order, other lines and line endings (CRLF or
/// LF, as the text has them) kept. The last `key = ...` line is changed (the one the parser keeps); a missing key is
/// appended. Works on bytes: a non-UTF-8 byte elsewhere in the file is kept as it is.
pub fn ini_set(text: &[u8], key: &str, value: &str) -> Vec<u8> {
    let key = key.trim();
    let value = value.trim();
    let crlf = text.windows(2).any(|w| w == b"\r\n");
    let eol: &[u8] = if crlf { b"\r\n" } else { b"\n" };
    // Lines with their terminators.
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut start = 0;
    for (i, &b) in text.iter().enumerate() {
        if b == b'\n' {
            lines.push(text.get(start..=i).unwrap_or_default());
            start = i + 1;
        }
    }
    if start < text.len() {
        lines.push(text.get(start..).unwrap_or_default());
    }
    let is_key = |line: &[u8]| {
        let mut l = line.trim_ascii();
        if let Some(rest) = l.strip_prefix("\u{feff}".as_bytes()) {
            l = rest.trim_ascii_start();
        }
        if l.starts_with(b"#") || l.starts_with(b";") || l.starts_with(b"[") {
            return false;
        }
        l.iter()
            .position(|&b| b == b'=')
            .and_then(|eq| l.get(..eq))
            .is_some_and(|k| k.trim_ascii().eq_ignore_ascii_case(key.as_bytes()))
    };
    let mut out = Vec::with_capacity(text.len() + key.len() + value.len() + 8);
    match lines.iter().rposition(|l| is_key(l)) {
        Some(at) => {
            for (i, line) in lines.iter().enumerate() {
                if i != at {
                    out.extend_from_slice(line);
                    continue;
                }
                // Keep everything up to the '=' (indentation, the key as spelt, a BOM) and the spacing after it.
                let body_len = line.trim_ascii_end().len();
                let body = line.get(..body_len).unwrap_or_default();
                let ending = line.get(body_len..).unwrap_or_default();
                let eq = body.iter().position(|&b| b == b'=').unwrap_or(body.len());
                let head = body.get(..=eq).unwrap_or(body);
                let after = body.get(eq + 1..).unwrap_or_default();
                let value_at = after.len() - after.trim_ascii_start().len();
                let gap = after.get(..value_at).unwrap_or_default();
                out.extend_from_slice(head);
                if value.is_empty() {
                    // "key =" as the default ini writes an empty value.
                } else if after.is_empty() {
                    // "key =" with no value yet: "key = value".
                    out.push(b' ');
                } else {
                    out.extend_from_slice(gap);
                }
                out.extend_from_slice(value.as_bytes());
                // The line's own ending (only whitespace after the value is dropped; a last line may have none).
                let nl = ending.iter().position(|&b| b == b'\r' || b == b'\n').and_then(|p| ending.get(p..)).unwrap_or_default();
                out.extend_from_slice(nl);
            }
        }
        None => {
            out.extend_from_slice(text);
            if !text.is_empty() && !text.ends_with(b"\n") {
                out.extend_from_slice(eol);
            }
            out.extend_from_slice(key.as_bytes());
            out.extend_from_slice(b" =");
            if !value.is_empty() {
                out.push(b' ');
                out.extend_from_slice(value.as_bytes());
            }
            out.extend_from_slice(eol);
        }
    }
    out
}

/// Writes `edits` (key, value) into the ini at `path` in place ([`ini_set`]), through a temporary file renamed over
/// the original: a crash never leaves half a file. A missing file starts from [`Settings::DEFAULT_INI`].
pub fn write_keys(path: &std::path::Path, edits: &[(&str, String)]) -> std::io::Result<()> {
    let mut text = match std::fs::read(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::DEFAULT_INI.as_bytes().to_vec(),
        Err(e) => return Err(e),
    };
    for (k, v) in edits {
        text = ini_set(&text, k, v);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = (|| {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&text)?;
        // On disk before it replaces the original: a crash right after the rename never leaves an empty ini.
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        // No temporary file left behind, whichever step failed.
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Watches the ini file and re-parses it when its modified time changes.
pub struct Watcher {
    path: PathBuf,
    mtime: Option<SystemTime>,
    last_check: Instant,
}

impl Watcher {
    /// Load settings, writing `DEFAULT_INI` first if the file is missing.
    pub fn new(path: PathBuf) -> (Watcher, Settings) {
        if !path.exists() {
            match std::fs::write(&path, Settings::DEFAULT_INI) {
                Ok(()) => log::line(format_args!("wrote default settings to {}", path.display())),
                Err(e) => log::line(format_args!("cannot write {}: {e}", path.display())),
            }
        }
        let mut w = Watcher { path, mtime: None, last_check: Instant::now() };
        let s = w.load().unwrap_or_default();
        (w, s)
    }

    fn load(&mut self) -> Option<Settings> {
        self.mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        // Lossy: a byte that is not UTF-8 (an ini saved as Latin-1, an accent in a comment) costs that character only,
        // never every setting.
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let (s, warnings) = Settings::parse(&String::from_utf8_lossy(&bytes));
                for w in warnings {
                    log::line(format_args!("settings: {w}"));
                }
                Some(s)
            }
            Err(e) => {
                log::line(format_args!("settings: cannot read {}: {e} (using defaults)", self.path.display()));
                None
            }
        }
    }

    /// Returns new settings if the file changed since the last load; checks at most every 500 ms.
    pub fn poll(&mut self) -> Option<Settings> {
        if self.last_check.elapsed() < POLL_INTERVAL {
            return None;
        }
        self.last_check = Instant::now();
        let m = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()?;
        if Some(m) == self.mtime {
            return None;
        }
        let s = self.load();
        if s.is_some() {
            log::line("settings reloaded");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn release_readme_documents_every_default_key() {
        const README: &str = include_str!("../../../dist/README.md");
        let mut keys = 0;
        for line in Settings::DEFAULT_INI.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            if let Some((key, _)) = line.split_once('=') {
                keys += 1;
                let cell = format!("| `{}` |", key.trim());
                assert!(README.matches(&cell).count() >= 2, "dist/README.md needs a settings row in both the French and English tables for `{}`", key.trim());
            }
        }
        assert!(keys >= 20, "parsed only {keys} keys from DEFAULT_INI");
    }

    #[test]
    fn defaults_parse_cleanly() {
        let (s, w) = Settings::parse(Settings::DEFAULT_INI);
        assert!(w.is_empty());
        assert_eq!(s.steer_lock_deg, 225.0);
        assert_eq!(s.default_mode, GearMode::HPattern);
    }

    #[test]
    fn bad_values_keep_defaults_and_warn() {
        let (s, w) = Settings::parse("spring = 400\nsteer = Q\nnope = 1\nanti_deadzone = abc");
        assert_eq!(s.spring, 30);
        assert_eq!(s.axis_steer.axis, Axis::X);
        assert_eq!(w.len(), 4);
    }

    #[test]
    fn device_keys_are_off_by_default_and_parse() {
        let d = Settings::default();
        assert!(d.pedals_device.is_empty() && d.shifter_device.is_empty() && d.handbrake_device.is_empty());
        assert_eq!((d.axis_handbrake.axis, d.handbrake_threshold, d.handbrake_button), (Axis::None, 0.5, 0));
        let (s, w) = Settings::parse(
            "pedals_device = VID_30B7&PID_1001\nshifter_device = TH8A\nhandbrake_device = hand brake\nhandbrake = Rx-\nhandbrake_threshold = 0.3\nhandbrake_button = 2",
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.pedals_device.as_str(), s.shifter_device.as_str(), s.handbrake_device.as_str()), ("VID_30B7&PID_1001", "TH8A", "hand brake"));
        assert_eq!((s.axis_handbrake, s.handbrake_threshold, s.handbrake_button), (AxisMap { axis: Axis::Rx, invert: true }, 0.3, 2));
        let (s, w) = Settings::parse("handbrake = W\nhandbrake_threshold = 0\nhandbrake_button = x");
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn the_stalk_and_pad_mute_parse() {
        let d = Settings::default();
        assert!(d.pad_mute && d.indicator_device.is_empty());
        assert_eq!((d.indicator_left, d.indicator_right, d.indicator_neutral), (0, 0, 0));
        let (s, w) = Settings::parse("pad_mute = 0\nindicator_device = Stalk\nindicator_left = 3\nindicator_right = 4\nindicator_neutral = 5");
        assert!(w.is_empty() && !s.pad_mute, "{w:?}");
        assert_eq!((s.indicator_device.as_str(), s.indicator_left, s.indicator_right, s.indicator_neutral), ("Stalk", 3, 4, 5));
        assert_eq!(Settings::parse("indicator_neutral = Release").0.indicator_neutral, INDICATOR_RELEASE);
        assert_eq!(Settings::parse("indicator_neutral = centre").1.len(), 1);
    }

    #[test]
    fn pad_takeover_is_on_by_default_and_parses() {
        assert!(Settings::default().pad_takeover);
        let (s, w) = Settings::parse("pad_takeover = 0");
        assert!(!s.pad_takeover && w.is_empty(), "{w:?}");
        assert!(Settings::DEFAULT_INI.contains("\npad_takeover = 1\n"), "documented in the default ini");
    }

    #[test]
    fn inverted_axis_and_lists() {
        let (s, _) = Settings::parse("brake = Rz-\nshifter = 13,8,9,10,11,12,14\nbuttons = 1=A,2=B");
        assert!(s.axis_brake.invert);
        assert_eq!(s.shifter, [13, 8, 9, 10, 11, 12, 14]);
        assert_eq!(s.buttons, vec![(1, 0x1000), (2, 0x2000)]);
    }

    #[test]
    fn watcher_writes_missing_file_and_reloads() {
        let dir = std::env::temp_dir().join(format!(
            "gta6wheel-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gta6_wheel.ini");
        let (mut w, s) = Watcher::new(path.clone());
        assert_eq!(s.spring, 30);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), Settings::DEFAULT_INI);
        std::thread::sleep(Duration::from_millis(600));
        assert!(w.poll().is_none());
        std::fs::write(&path, "spring = 70\n").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(10)).unwrap();
        drop(f);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(w.poll().map(|s| s.spring), Some(70));
        std::thread::sleep(Duration::from_millis(600));
        assert!(w.poll().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_utf8_ini_still_loads_its_settings() {
        let dir = std::env::temp_dir().join(format!(
            "gta6wheel-test-latin1-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gta6_wheel.ini");
        // Saved as Latin-1 by an old editor: "é" is the single byte 0xE9 (not UTF-8).
        std::fs::write(&path, b"# r\xe9glages\nspring = 70\n").unwrap();
        let (_, s) = Watcher::new(path);
        assert_eq!(s.spring, 70, "one bad byte in a comment must not drop every setting");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fake_mode_key_parses_key_names() {
        assert_eq!(Settings::default().fake_mode_key, VK_INSERT, "Insert by default, not F11 (Kerosene's noclip)");
        for (name, vk) in [
            ("Insert", 0x2D),
            ("home", 0x24),
            ("END", 0x23),
            ("Delete", 0x2E),
            ("Pause", 0x13),
            ("F1", 0x70),
            ("f9", 0x78),
            ("F12", 0x7B),
        ] {
            let (s, w) = Settings::parse(&format!("fake_mode_key = {name}"));
            assert!(w.is_empty(), "{name}: {w:?}");
            assert_eq!(s.fake_mode_key, vk, "{name}");
        }
        for bad in ["F0", "F13", "Space", "", "F", "0x2D"] {
            let (s, w) = Settings::parse(&format!("fake_mode_key = {bad}"));
            assert_eq!((s.fake_mode_key, w.len()), (VK_INSERT, 1), "{bad:?} keeps the default with a warning");
        }
    }

    #[test]
    fn autotest_is_off_by_default_and_its_key_parses_like_fake_mode_key() {
        let d = Settings::default();
        assert!(!d.autotest, "the test pilot is off unless the ini turns it on");
        assert_eq!(d.autotest_key, VK_DELETE, "Delete: no VODKA, Kerosene or ViceHook binding");
        assert_ne!(d.autotest_key, 0x76, "not F7 (VODKA's first-person view)");
        assert_ne!(d.autotest_key, d.fake_mode_key);
        let (s, w) = Settings::parse("autotest = 1\nautotest_key = F1");
        assert!(w.is_empty(), "{w:?}");
        assert!(s.autotest);
        assert_eq!(s.autotest_key, 0x70);
        for (name, vk) in [("Home", 0x24), ("pause", 0x13), ("END", 0x23), ("Insert", 0x2D), ("f12", 0x7B)] {
            assert_eq!(Settings::parse(&format!("autotest_key = {name}")).0.autotest_key, vk, "{name}");
        }
        let (s, w) = Settings::parse("autotest_key = Space\nautotest = maybe");
        assert_eq!((s.autotest_key, s.autotest, w.len()), (VK_DELETE, false, 2));
    }

    #[test]
    fn keep_sdl_is_still_accepted_and_means_auto() {
        assert!(!Settings::default().keep_sdl);
        let (s, w) = Settings::parse("keep_sdl = 1");
        assert!(s.keep_sdl && w.is_empty(), "{w:?}");
        assert_eq!(s.input_path, InputPath::Auto);
        let (s, w) = Settings::parse("input_path = xinput\nkeep_sdl = 1");
        assert!(w.is_empty());
        assert_eq!(s.input_path, InputPath::Auto, "keep_sdl = 1 is input_path = auto (the last line wins)");
        let (s, w) = Settings::parse("keep_sdl = 0");
        assert!(w.is_empty() && !s.keep_sdl);
        assert_eq!(s.input_path, InputPath::Auto, "keep_sdl = 0 (phase 1's default line) no longer forces XInput");
        let (s, w) = Settings::parse("keep_sdl = 0\ninput_path = xinput");
        assert!(w.is_empty());
        assert_eq!(s.input_path, InputPath::Xinput);
        let (s, w) = Settings::parse("keep_sdl = maybe");
        assert!(!s.keep_sdl);
        assert_eq!(w.len(), 1);
        assert!(!Settings::DEFAULT_INI.contains("\nkeep_sdl"), "deprecated: no longer in the default ini");
    }

    #[test]
    fn input_path_parses_and_defaults_to_auto() {
        assert_eq!(Settings::default().input_path, InputPath::Auto);
        assert_eq!(Settings::parse("").0.input_path, InputPath::Auto, "missing ini: same");
        for (v, want) in [("auto", InputPath::Auto), ("SDL", InputPath::Sdl), ("xinput", InputPath::Xinput), (" XInput", InputPath::Xinput)] {
            let (s, w) = Settings::parse(&format!("input_path = {v}"));
            assert!(w.is_empty(), "{v}: {w:?}");
            assert_eq!(s.input_path, want, "{v}");
        }
        let (s, w) = Settings::parse("input_path = hid");
        assert_eq!((s.input_path, w.len()), (InputPath::Auto, 1), "bad value: default with a warning");
        assert!(Settings::DEFAULT_INI.contains("\ninput_path = auto\n"), "documented in the default ini");
    }

    #[test]
    fn research_is_off_by_default_and_parses() {
        assert!(!Settings::default().research, "the discovery logging is off unless the ini turns it on");
        let (s, w) = Settings::parse("research = 1");
        assert!(s.research && w.is_empty(), "{w:?}");
        let (s, w) = Settings::parse("research = maybe");
        assert!(!s.research);
        assert_eq!(w.len(), 1);
        assert!(Settings::DEFAULT_INI.contains("\nresearch = 0\n"), "documented in the default ini");
    }

    #[test]
    fn steer_direct_is_on_by_default_and_parses() {
        assert!(Settings::default().steer_direct, "on by default since v0.2.0 (validated in game, run 16)");
        let (s, w) = Settings::parse("steer_direct = 0");
        assert!(!s.steer_direct && w.is_empty(), "{w:?}");
        let (s, w) = Settings::parse("steer_direct = maybe");
        assert!(s.steer_direct);
        assert_eq!(w.len(), 1);
        assert!(Settings::DEFAULT_INI.contains("\nsteer_direct = 1\n"), "documented in the default ini");
    }

    #[test]
    fn wheel_anim_is_on_by_default_and_parses() {
        assert!(Settings::default().wheel_anim, "the cabin wheel follows the real one by default");
        let (s, w) = Settings::parse("wheel_anim = 0");
        assert!(!s.wheel_anim && w.is_empty(), "{w:?}");
        let (s, w) = Settings::parse("wheel_anim = sometimes");
        assert!(s.wheel_anim);
        assert_eq!(w.len(), 1);
        assert!(Settings::DEFAULT_INI.contains("\nwheel_anim = 1\n"), "documented in the default ini");
    }

    #[test]
    fn per_vehicle_lock_keys_parse_with_ranges() {
        let d = Settings::default();
        assert_eq!((d.steer_ratio, d.steer_ratio_heavy, d.heavy_kg, d.steer_lock_default_deg), (15.0, 22.0, 3500.0, 40.0));
        assert!(d.speed_steer_reduction, "the game's speed reduction stays stock by default");
        let (s, w) = Settings::parse(
            "steer_ratio = 18\nsteer_ratio_heavy = 25\nheavy_kg = 5000\nsteer_lock_default_deg = 35\nspeed_steer_reduction = 0",
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.steer_ratio, s.steer_ratio_heavy, s.heavy_kg, s.steer_lock_default_deg), (18.0, 25.0, 5000.0, 35.0));
        assert!(!s.speed_steer_reduction);
        assert_eq!(Settings::parse("steer_ratio = 0").0.steer_ratio, 0.0, "0 turns the per-vehicle lock off");
        let (s, w) = Settings::parse(
            "steer_ratio = 41\nsteer_ratio_heavy = 0\nheavy_kg = 100\nsteer_lock_default_deg = 90\nspeed_steer_reduction = x",
        );
        assert_eq!(w.len(), 5, "{w:?}");
        assert_eq!(s, Settings::default());
        for key in ["steer_ratio = 15", "steer_ratio_heavy = 22", "heavy_kg = 3500", "steer_lock_default_deg = 40", "speed_steer_reduction = 1"] {
            assert!(Settings::DEFAULT_INI.contains(&format!("\n{key}\n")), "{key} documented in the default ini");
        }
    }

    #[test]
    fn weight_keys_parse_with_ranges() {
        let d = Settings::default();
        assert!(d.weight_by_mass);
        assert_eq!(d.weight_max, 2.0);
        let (s, w) = Settings::parse("weight_by_mass = 0\nweight_max = 3.5");
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.weight_by_mass);
        assert_eq!(s.weight_max, 3.5);
        let (s, w) = Settings::parse("weight_by_mass = x\nweight_max = 0.5\nweight_max = 5");
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(s, Settings::default());
        for key in ["weight_by_mass = 1", "weight_max = 2"] {
            assert!(Settings::DEFAULT_INI.contains(&format!("\n{key}\n")), "{key} documented in the default ini");
        }
    }

    #[test]
    fn impact_keys_parse_with_ranges() {
        let d = Settings::default();
        assert!(d.impacts);
        assert_eq!((d.impact_strength, d.impact_threshold_g), (0.7, 2.5));
        let (s, w) = Settings::parse("impacts = 0\nimpact_strength = -0.5\nimpact_threshold_g = 4");
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.impacts);
        assert_eq!((s.impact_strength, s.impact_threshold_g), (-0.5, 4.0));
        let (s, w) = Settings::parse("impacts = x\nimpact_strength = 1.5\nimpact_threshold_g = 0.5\nimpact_threshold_g = 25");
        assert_eq!(w.len(), 4, "{w:?}");
        assert_eq!(s, Settings::default());
        let (s, w) = Settings::parse("impact_threshold_long_g = 6\nimpact_threshold_long_g = 0.5\nimpact_threshold_long_g = 31");
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!((d.impact_threshold_long_g, s.impact_threshold_long_g), (4.0, 6.0));
        for key in ["impacts = 1", "impact_strength = 0.7", "impact_threshold_g = 2.5", "impact_threshold_long_g = 4"] {
            assert!(Settings::DEFAULT_INI.contains(&format!("\n{key}\n")), "{key} documented in the default ini");
        }
    }

    #[test]
    fn passenger_impacts_is_on_by_default_and_parses() {
        assert!(Settings::default().passenger_impacts);
        let (s, w) = Settings::parse("passenger_impacts = 0");
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.passenger_impacts);
        assert_eq!(Settings { passenger_impacts: true, ..s }, Settings::default(), "nothing else changed");
        let (s, w) = Settings::parse("passenger_impacts = maybe");
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(s.passenger_impacts);
        // Documented in the impacts section, after its last key.
        let ini = Settings::DEFAULT_INI;
        let at = |k: &str| ini.find(k).unwrap_or(usize::MAX);
        assert!(at("\npassenger_impacts = 1\n") != usize::MAX, "documented in the default ini");
        assert!(at("\nimpact_threshold_long_g = 4\n") < at("\npassenger_impacts = 1\n"));
        assert!(at("\npassenger_impacts = 1\n") < at("[debug]"));
    }

    #[test]
    fn autodrive_is_on_by_default_and_parses() {
        assert!(Settings::default().autodrive);
        let (s, w) = Settings::parse("autodrive = 0");
        assert!(!s.autodrive && w.is_empty(), "{w:?}");
        assert_eq!(Settings { autodrive: true, ..s }, Settings::default(), "nothing else changed");
        let (s, w) = Settings::parse("autodrive = maybe");
        assert!(s.autodrive);
        assert_eq!(w.len(), 1);
        assert!(Settings::DEFAULT_INI.contains("\nautodrive = 1\n"), "documented in the default ini");
    }

    #[test]
    fn autodrive_follow_is_on_by_default_and_parses_with_its_range() {
        let d = Settings::default();
        assert!(d.autodrive_follow);
        assert_eq!(d.autodrive_follow_strength, 0.3);
        let (s, w) = Settings::parse("autodrive_follow = 0\nautodrive_follow_strength = 0.8");
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.autodrive_follow);
        assert_eq!(s.autodrive_follow_strength, 0.8);
        let (s, w) =
            Settings::parse("autodrive_follow = maybe\nautodrive_follow_strength = 1.5\nautodrive_follow_strength = -0.1");
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(s.autodrive_follow);
        assert_eq!(s.autodrive_follow_strength, 0.3);
        for key in ["\nautodrive_follow = 1\n", "\nautodrive_follow_strength = 0.3\n"] {
            assert!(Settings::DEFAULT_INI.contains(key), "documented in the default ini: {key:?}");
        }
    }

    #[test]
    fn tyre_keys_parse_as_percentages() {
        let d = Settings::default();
        assert_eq!((d.tyre_feel, d.surface_feel, d.damage_feel), (60, 50, 60));
        let (s, w) = Settings::parse("tyre_feel = 0\nsurface_feel = 100\ndamage_feel = 35");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.tyre_feel, s.surface_feel, s.damage_feel), (0, 100, 35));
        let (s, w) = Settings::parse("tyre_feel = 101\nsurface_feel = -1\ndamage_feel = x");
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(s, Settings::default());
        for key in ["\ntyre_feel = 60\n", "\nsurface_feel = 50\n", "\ndamage_feel = 60\n"] {
            assert!(Settings::DEFAULT_INI.contains(key), "documented in the default ini: {key:?}");
        }
    }

    #[test]
    fn hud_is_off_by_default_and_parses() {
        let d = Settings::default();
        assert!(!d.hud && !d.hud_mph);
        let (s, w) = Settings::parse("hud = 1\nhud_mph = 1");
        assert!(s.hud && s.hud_mph && w.is_empty(), "{w:?}");
    }

    #[test]
    fn shift_leds_are_off_by_default_and_parse() {
        assert!(!Settings::default().shift_leds);
        let (s, w) = Settings::parse("shift_leds = 1");
        assert!(s.shift_leds && w.is_empty(), "{w:?}");
    }

    #[test]
    fn integration_defaults_match_the_default_ini() {
        let (s, w) = Settings::parse(Settings::DEFAULT_INI);
        assert!(w.is_empty(), "{w:?}");
        let d = Settings::default();
        for x in [&s, &d] {
            assert!(x.ffb_fade_in && x.ffb_guard && x.soft_clip && x.pad_takeover && x.stall);
            assert_eq!((x.abs_feel, x.shift_feel, x.engine_feel, x.stall_feel, x.air_feel), (40, 40, 15, 50, 60));
            assert!(x.cruise_control && x.speed_limiter && x.launch_control);
            assert_eq!((x.cruise_button, x.limiter_button, x.launch_button), (0, 0, 0));
            assert!(!x.auto_blip && !x.ignition_cut && !x.clutch_bite && !x.gear_grind);
            assert!(!x.hud && !x.ffb_invert && !x.shift_leds);
            assert_eq!((x.drift_assist, x.min_force), (0, 0));
            assert_eq!(x.feel_preset, crate::preset::FeelPreset::Off);
        }
    }

    #[test]
    fn stall_is_on_by_default_and_parses() {
        assert!(Settings::default().stall);
        let (s, w) = Settings::parse("stall = 0");
        assert!(!s.stall && w.is_empty(), "{w:?}");
        assert!(Settings::DEFAULT_INI.contains("\nstall = 1\n"), "documented in the default ini");
    }

    #[test]
    fn assist_defaults_and_parse() {
        let d = Settings::default();
        assert!(d.cruise_control && d.speed_limiter && d.launch_control);
        assert!(!d.auto_blip && !d.ignition_cut && d.drift_assist == 0);
        assert_eq!(crate::assists::consumed(&d), 0);
        assert_eq!((d.cruise_button, d.limiter_button, d.launch_button), (0, 0, 0));
        let (s, w) = Settings::parse(
            "cruise_control = 1\ncruise_button = 7\nspeed_limiter = 1\nlimiter_button = 8\nlaunch_control = 1\nlaunch_button = 9\nauto_blip = 1\nignition_cut = 1\ndrift_assist = 40",
        );
        assert!(w.is_empty(), "{w:?}");
        assert!(s.cruise_control && s.speed_limiter && s.launch_control && s.auto_blip && s.ignition_cut);
        assert_eq!((s.cruise_button, s.limiter_button, s.launch_button, s.drift_assist), (7, 8, 9, 40));
    }

    #[test]
    fn clutch_bite_and_grind_are_off_by_default_and_parse_with_ranges() {
        let d = Settings::default();
        assert!(!d.clutch_bite && !d.gear_grind);
        let (s, w) = Settings::parse("clutch_bite = 1\nclutch_bite_point = 60\nclutch_bite_width = 15\ngear_grind = 1");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.clutch_bite, s.clutch_bite_point, s.clutch_bite_width, s.gear_grind), (true, 60, 15, true));
        let (s, w) = Settings::parse("clutch_bite_point = 95\nclutch_bite_width = 0");
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn weather_feel_parses_default_60() {
        assert_eq!(Settings::default().weather_feel, 60);
        assert_eq!(Settings::parse("weather_feel = 0").0.weather_feel, 0);
        assert!(Settings::DEFAULT_INI.contains("\nweather_feel = 60\n"), "documented in the default ini");
    }

    #[test]
    fn road_feel_parses_from_0_to_2_default_1() {
        let d = Settings::default();
        assert_eq!(d.road_feel, 1.0);
        let (s, w) = Settings::parse("road_feel = 0");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.road_feel, 0.0);
        let (s, w) = Settings::parse("road_feel = 1.5");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.road_feel, 1.5);
        assert_eq!(Settings::parse("road_feel = 2").0.road_feel, 2.0);
        let (s, w) = Settings::parse("road_feel = 2.1\nroad_feel = -0.1\nroad_feel = x");
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(s, Settings::default());
        assert!(Settings::DEFAULT_INI.contains("\nroad_feel = 1\n"), "documented in the default ini");
    }

    #[test]
    fn menu_keys_parse_like_fake_mode_key_and_mode_combo() {
        let d = Settings::default();
        assert_eq!(d.menu_key, VK_HOME);
        assert_ne!(d.menu_key, 0x76, "not F7 (VODKA's first-person view)");
        assert!(d.menu_combo.is_empty(), "no wheel combo by default");
        assert_eq!(d.language, Language::Auto);
        let (s, w) = Settings::parse("menu_key = End\nmenu_combo = 3, 4\nlanguage = FR");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((s.menu_key, s.menu_combo.clone(), s.language), (0x23, vec![3, 4], Language::Fr));
        assert_eq!(Settings::parse("language = en").0.language, Language::En);
        assert_eq!(Settings::parse("language = RU").0.language, Language::Ru);
        assert_eq!(Settings::parse("menu_combo = 7").0.menu_combo, vec![7]);
        assert_eq!(Settings::parse("menu_combo =").0.menu_combo, Vec::<u8>::new());
        for (name, vk) in [("F1", 0x70), ("f12", 0x7B), ("Insert", 0x2D), ("pause", 0x13)] {
            assert_eq!(Settings::parse(&format!("menu_key = {name}")).0.menu_key, vk, "{name}");
        }
        let (s, w) = Settings::parse("menu_key = Space\nmenu_combo = 1,x\nmenu_combo = 300\nlanguage = de");
        assert_eq!(w.len(), 4, "{w:?}");
        assert_eq!(s, Settings::default());
        for key in ["\nmenu_key = Home\n", "\nmenu_combo =\n", "\nlanguage = auto\n"] {
            assert!(Settings::DEFAULT_INI.contains(key), "documented in the default ini: {key:?}");
        }
    }

    #[test]
    fn mark_key_is_end_by_default_parses_like_menu_key_and_stays_out_of_the_default_ini() {
        let d = Settings::default();
        assert_eq!(d.mark_key, VK_END);
        assert_eq!(VK_END, 0x23);
        for taken in [d.fake_mode_key, d.autotest_key, d.menu_key] {
            assert_ne!(d.mark_key, taken, "not a key the mod already uses");
        }
        assert!(!(0x74..=0x79).contains(&d.mark_key), "not F5-F10 (VODKA's keys)");
        let (s, w) = Settings::parse("mark_key = F10");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.mark_key, 0x79);
        assert_eq!(Settings::parse("mark_key = Pause").0.mark_key, 0x13);
        let (s, w) = Settings::parse("mark_key = Space");
        assert_eq!((s.mark_key, w.len()), (VK_END, 1), "a bad name keeps End with a warning");
        assert!(!Settings::DEFAULT_INI.contains("\nmark_key"), "development only: not a default ini line");
        assert!(Settings::DEFAULT_INI.contains("mark_key"), "named in the research comment");
    }

    #[test]
    fn set_parses_one_key_like_an_ini_line() {
        let mut s = Settings::default();
        assert!(s.set("Spring", " 55 ").is_ok());
        assert_eq!(s.spring, 55);
        assert!(s.set("spring", "101").is_err());
        assert_eq!(s.spring, 55, "an error leaves it unchanged");
        assert!(s.set("default_mode", "sequential").is_ok());
        assert_eq!(s.default_mode, GearMode::Sequential);
        assert!(s.set("nope", "1").is_err());
    }

    #[test]
    fn ini_set_changes_the_line_in_place_with_lf() {
        let text = "# comment\n[ffb]\nffb = 1\n# 0..100\nspring = 30\ndamper = 15\n";
        let out = ini_set(text.as_bytes(), "spring", "45");
        assert_eq!(String::from_utf8(out).unwrap(), "# comment\n[ffb]\nffb = 1\n# 0..100\nspring = 45\ndamper = 15\n");
        // The spacing as written, the key as spelt, any indentation.
        let out = ini_set(b"  Spring=30\nx = 1\n", "spring", "5");
        assert_eq!(out, b"  Spring=5\nx = 1\n");
        let out = ini_set(b"spring =   30   \n", "spring", "5");
        assert_eq!(out, b"spring =   5\n");
        // A key in a comment is not the key.
        let out = ini_set(b"# spring = 30\nspring = 30\n", "spring", "6");
        assert_eq!(out, b"# spring = 30\nspring = 6\n");
        // A key that only starts like another is not it.
        let out = ini_set(b"spring_speed = 40\nspring = 30\n", "spring", "7");
        assert_eq!(out, b"spring_speed = 40\nspring = 7\n");
    }

    #[test]
    fn ini_set_keeps_crlf_and_a_last_line_without_ending() {
        let text = b"# r\xe9glages\r\n[ffb]\r\nspring = 30\r\ndamper = 15";
        let out = ini_set(text, "spring", "50");
        assert_eq!(out, b"# r\xe9glages\r\n[ffb]\r\nspring = 50\r\ndamper = 15", "a non-UTF-8 byte is kept");
        let out = ini_set(&out, "damper", "20");
        assert_eq!(out, b"# r\xe9glages\r\n[ffb]\r\nspring = 50\r\ndamper = 20");
        // Missing: appended with the file's line ending (after ending the unterminated last line).
        let out = ini_set(&out, "rumble", "10");
        assert_eq!(out, b"# r\xe9glages\r\n[ffb]\r\nspring = 50\r\ndamper = 20\r\nrumble = 10\r\n");
    }

    #[test]
    fn ini_set_appends_a_missing_key_and_changes_the_last_of_two() {
        assert_eq!(ini_set(b"ffb = 1\n", "spring", "30"), b"ffb = 1\nspring = 30\n");
        assert_eq!(ini_set(b"", "spring", "30"), b"spring = 30\n");
        assert_eq!(ini_set(b"spring = 1\nspring = 2\n", "spring", "3"), b"spring = 1\nspring = 3\n", "the one the parser keeps");
        // A BOM before the first key.
        assert_eq!(ini_set("\u{feff}spring = 1\n".as_bytes(), "spring", "2"), "\u{feff}spring = 2\n".as_bytes());
    }

    #[test]
    fn ini_set_handles_values_with_spaces_and_empty_values() {
        let out = ini_set(b"device = Logitech G29 Driving Force\nffb = 1\n", "device", "PXN V99 Racing Wheel");
        assert_eq!(out, b"device = PXN V99 Racing Wheel\nffb = 1\n");
        let (s, w) = Settings::parse(std::str::from_utf8(&out).unwrap());
        assert!(w.is_empty());
        assert_eq!(s.device, "PXN V99 Racing Wheel");
        assert_eq!(ini_set(b"device =\n", "device", "PXN V99"), b"device = PXN V99\n");
        assert_eq!(ini_set(b"device = PXN V99\n", "device", ""), b"device =\n");
        assert_eq!(ini_set(b"x = 1\n", "menu_combo", ""), b"x = 1\nmenu_combo =\n");
    }

    #[test]
    fn ini_set_on_the_default_ini_changes_one_line_only() {
        for (key, value) in [("spring", "35"), ("impact_strength", "-0.4"), ("default_mode", "automatic"), ("language", "fr")] {
            let out = String::from_utf8(ini_set(Settings::DEFAULT_INI.as_bytes(), key, value)).unwrap();
            let before: Vec<&str> = Settings::DEFAULT_INI.lines().collect();
            let after: Vec<&str> = out.lines().collect();
            assert_eq!(before.len(), after.len(), "{key}");
            let changed: Vec<_> = before.iter().zip(&after).filter(|(a, b)| a != b).collect();
            assert_eq!(changed.len(), 1, "{key}: {changed:?}");
            assert_eq!(*changed[0].1, format!("{key} = {value}"));
            let mut want = Settings::default();
            want.set(key, value).unwrap();
            assert_eq!(Settings::parse(&out), (want, vec![]), "{key}");
        }
    }

    #[test]
    fn write_keys_replaces_the_file_through_a_temporary() {
        let dir = std::env::temp_dir().join(format!(
            "gta6wheel-test-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gta6_wheel.ini");
        std::fs::write(&path, b"# mine\r\nspring = 30\r\nffb = 1\r\n").unwrap();
        write_keys(&path, &[("spring", "60".into()), ("ffb", "0".into()), ("rumble", "5".into())]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"# mine\r\nspring = 60\r\nffb = 0\r\nrumble = 5\r\n");
        assert!(!dir.join("gta6_wheel.ini.tmp").exists(), "the temporary file is renamed away");
        // A missing file starts from the default ini.
        std::fs::remove_file(&path).unwrap();
        write_keys(&path, &[("spring", "60".into())]).unwrap();
        let (s, w) = Settings::parse(&std::fs::read_to_string(&path).unwrap());
        assert!(w.is_empty());
        assert_eq!(s, Settings { spring: 60, ..Settings::default() });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_matches_default_ini() {
        assert_eq!(builtin(), Settings::default());
        assert_eq!(builtin(), Settings::parse("").0);
    }
}
