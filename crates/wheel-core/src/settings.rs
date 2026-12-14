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
    pub axis_steer: AxisMap,
    pub axis_gas: AxisMap,
    pub axis_brake: AxisMap,
    pub axis_clutch: AxisMap,
    pub pedal_deadzone: f32,
    pub clutch_threshold: f32,
    /// Buttons for R,1..6; 0 = none.
    pub shifter: [u8; 7],
    pub paddle_up: u8,
    pub paddle_down: u8,
    pub mode_combo: Vec<u8>,
    pub default_mode: GearMode,
    pub require_clutch: bool,
    /// Wheel button -> XInput bit.
    pub buttons: Vec<(u8, u16)>,
    pub ffb: bool,
    pub spring: u32,
    pub spring_speed: u32,
    pub damper: u32,
    pub rumble: u32,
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
        axis_steer: am(Axis::X),
        axis_gas: am(Axis::Y),
        axis_brake: am(Axis::Rz),
        axis_clutch: am(Axis::Slider0),
        pedal_deadzone: 0.03,
        clutch_threshold: 0.6,
        shifter: [0; 7],
        paddle_up: 0,
        paddle_down: 0,
        mode_combo: Vec::new(),
        default_mode: GearMode::HPattern,
        require_clutch: false,
        buttons: Vec::new(),
        ffb: true,
        spring: 30,
        spring_speed: 40,
        damper: 15,
        rumble: 50,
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
        probe: false,
        probe_env: false,
        fake_wheel: false,
        fake_mode_key: VK_INSERT,
        input_path: InputPath::Auto,
        keep_sdl: false,
        autotest: false,
        autotest_key: VK_DELETE,
        research: false,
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
        Ok(n) if n <= 100 => Ok(n),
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

/// A key name for `fake_mode_key` and `autotest_key`: its Windows virtual-key code.
fn parse_key(v: &str) -> Result<u8, String> {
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
        "wheel_range_deg" => s.wheel_range_deg = parse_f32(v, 90.0, 2520.0)?,
        "steer_lock_deg" => s.steer_lock_deg = parse_f32(v, 10.0, 1260.0)?,
        "anti_deadzone" => s.anti_deadzone = parse_f32(v, 0.0, 0.6)?,
        "center_deadband_deg" => s.center_deadband_deg = parse_f32(v, 0.0, 5.0)?,
        "steer_ratio" => s.steer_ratio = parse_f32(v, 0.0, 40.0)?,
        "steer_ratio_heavy" => s.steer_ratio_heavy = parse_f32(v, 1.0, 40.0)?,
        "heavy_kg" => s.heavy_kg = parse_f32(v, 500.0, 100_000.0)?,
        "steer_lock_default_deg" => s.steer_lock_default_deg = parse_f32(v, 10.0, 80.0)?,
        "speed_steer_reduction" => s.speed_steer_reduction = parse_bool(v)?,
        "steer_direct" => s.steer_direct = parse_bool(v)?,
        "steer" => s.axis_steer = parse_axis(v)?,
        "gas" => s.axis_gas = parse_axis(v)?,
        "brake" => s.axis_brake = parse_axis(v)?,
        "clutch" => s.axis_clutch = parse_axis(v)?,
        "pedal_deadzone" => s.pedal_deadzone = parse_f32(v, 0.0, 0.3)?,
        "clutch_threshold" => s.clutch_threshold = parse_f32(v, 0.1, 0.95)?,
        "shifter" => s.shifter = parse_shifter(v)?,
        "paddle_up" => s.paddle_up = parse_u8(v)?,
        "paddle_down" => s.paddle_down = parse_u8(v)?,
        "mode_combo" => s.mode_combo = parse_u8_list(v)?,
        "default_mode" => s.default_mode = parse_mode(v)?,
        "require_clutch" => s.require_clutch = parse_bool(v)?,
        "buttons" => s.buttons = parse_buttons(v)?,
        "ffb" => s.ffb = parse_bool(v)?,
        "spring" => s.spring = parse_pct(v)?,
        "spring_speed" => s.spring_speed = parse_pct(v)?,
        "damper" => s.damper = parse_pct(v)?,
        "rumble" => s.rumble = parse_pct(v)?,
        "weight_by_mass" => s.weight_by_mass = parse_bool(v)?,
        "weight_max" => s.weight_max = parse_f32(v, 1.0, 4.0)?,
        "impacts" => s.impacts = parse_bool(v)?,
        "impact_strength" => s.impact_strength = parse_f32(v, -1.0, 1.0)?,
        "impact_threshold_g" => s.impact_threshold_g = parse_f32(v, 1.0, 20.0)?,
        "impact_threshold_long_g" => s.impact_threshold_long_g = parse_f32(v, 1.0, 30.0)?,
        "passenger_impacts" => s.passenger_impacts = parse_bool(v)?,
        "autodrive" => s.autodrive = parse_bool(v)?,
        "autodrive_follow" => s.autodrive_follow = parse_bool(v)?,
        "autodrive_follow_strength" => s.autodrive_follow_strength = parse_f32(v, 0.0, 1.0)?,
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

[pedals]
# Axes: X Y Z Rx Ry Rz Slider0 Slider1 None; trailing - inverts (e.g. Rz-)
steer = X
gas = Y
brake = Rz
clutch = Slider0
# 0..0.3
pedal_deadzone = 0.03
# 0.1..0.95
clutch_threshold = 0.6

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

[ffb]
ffb = 1
# 0..100
spring = 30
spring_speed = 40
damper = 15
rumble = 50
# Heavier wheel by vehicle mass (real wheel): spring and damper x (mass / 1400 kg)^0.5, at least 0.6 and at most
# weight_max (1..4), still stronger when parked as above. Until the mass is read: x1. 0 = off.
weight_by_mass = 1
weight_max = 2
# Directional impacts (real wheel): when the car is shoved (side hit, rear-end, kerb) the wheel gives a short kick
# the way the car is shoved (hit on its left: kick to the right); a front or rear hit and a kerb a short
# back-and-forth. impact_strength -1..1 (negative: the other way round, if the kick goes toward the hit);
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
# gta6_wheel.log. Reads only; nothing is written to the game.
research = 0
";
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
    fn builtin_matches_default_ini() {
        assert_eq!(builtin(), Settings::default());
        assert_eq!(builtin(), Settings::parse("").0);
    }
}
