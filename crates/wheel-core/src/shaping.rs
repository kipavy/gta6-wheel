//! Raw wheel state -> normalised input -> virtual pad.
use crate::settings::{Axis, AxisMap, Settings};
use crate::types::{PadOut, RawWheel, WheelInput};

pub const DPAD_UP: u16 = 0x1;
pub const DPAD_DOWN: u16 = 0x2;
pub const DPAD_LEFT: u16 = 0x4;
pub const DPAD_RIGHT: u16 = 0x8;

pub(crate) fn axis_index(a: Axis) -> Option<usize> {
    match a {
        Axis::X => Some(0),
        Axis::Y => Some(1),
        Axis::Z => Some(2),
        Axis::Rx => Some(3),
        Axis::Ry => Some(4),
        Axis::Rz => Some(5),
        Axis::Slider0 => Some(6),
        Axis::Slider1 => Some(7),
        Axis::None => None,
    }
}

fn raw_value(raw: &RawWheel, m: AxisMap) -> Option<i32> {
    axis_index(m.axis).and_then(|i| raw.axes.get(i).copied())
}

pub(crate) fn pedal(raw: &RawWheel, m: AxisMap, deadzone: f32) -> f32 {
    let Some(v) = raw_value(raw, m) else { return 0.0 };
    let mut p = (v as f32 / 65535.0).clamp(0.0, 1.0);
    if m.invert {
        p = 1.0 - p;
    }
    let span = 1.0 - deadzone;
    if p < deadzone || span <= 0.0 {
        0.0
    } else {
        ((p - deadzone) / span).clamp(0.0, 1.0)
    }
}

/// The throttle pedal: full from `full_throttle` % of its travel (the game's turbos build boost only at exactly full
/// throttle, and few pedals hold their very last percent).
pub(crate) fn throttle(raw: &RawWheel, s: &Settings) -> f32 {
    let full = (s.full_throttle as f32 / 100.0).clamp(0.5, 1.0);
    (pedal(raw, s.axis_gas, s.pedal_deadzone) / full).min(1.0)
}

fn steer(raw: &RawWheel, m: AxisMap) -> f32 {
    let Some(v) = raw_value(raw, m) else { return 0.0 };
    let s = ((v as f32 - 32767.5) / 32767.5).clamp(-1.0, 1.0);
    if m.invert {
        -s
    } else {
        s
    }
}

pub fn to_input(raw: &RawWheel, s: &Settings) -> WheelInput {
    WheelInput {
        steer: steer(raw, s.axis_steer),
        gas: throttle(raw, s),
        brake: pedal(raw, s.axis_brake, s.pedal_deadzone),
        clutch: pedal(raw, s.axis_clutch, s.pedal_deadzone),
        buttons: raw.buttons,
        pov: raw.pov,
    }
}

pub(crate) fn dpad(pov: Option<u16>) -> u16 {
    let Some(a) = pov else { return 0 };
    if a >= 36000 {
        return 0;
    }
    let mut bits = 0;
    if a >= 31500 || a <= 4500 {
        bits |= DPAD_UP;
    }
    if (4500..=13500).contains(&a) {
        bits |= DPAD_RIGHT;
    }
    if (13500..=22500).contains(&a) {
        bits |= DPAD_DOWN;
    }
    if (22500..=31500).contains(&a) {
        bits |= DPAD_LEFT;
    }
    bits
}

fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// How the game's steering lock reading (D+0x08) was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockUnit {
    /// 0.17..=1.4: radians (the expected unit).
    Radians,
    /// 10..=80: degrees.
    Degrees,
    /// Anything else: `steer_lock_default_deg`.
    Default,
}

/// The game's lock reading as degrees: 0.17..=1.4 is radians, 10..=80 degrees, anything else (NaN included)
/// `default_deg`.
pub fn game_lock_deg(raw: f32, default_deg: f32) -> (f32, LockUnit) {
    if (0.17..=1.4).contains(&raw) {
        (raw.to_degrees(), LockUnit::Radians)
    } else if (10.0..=80.0).contains(&raw) {
        (raw, LockUnit::Degrees)
    } else {
        (default_deg, LockUnit::Default)
    }
}

/// The per-vehicle steering: the game's full lock (degrees of the front wheels) and the steering ratio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleSteer {
    pub lock_deg: f32,
    pub ratio: f32,
}

/// The steering ratio for a vehicle of `mass_kg` (None: not known yet): `steer_ratio_heavy` from `heavy_kg` up.
pub fn steer_ratio(mass_kg: Option<f32>, s: &Settings) -> f32 {
    match mass_kg {
        Some(m) if m >= s.heavy_kg => s.steer_ratio_heavy,
        _ => s.steer_ratio,
    }
}

/// The per-vehicle steering for the game's raw lock reading (`None`: no reading, the phase-1 mapping is used), with
/// how the reading was taken. `None` too with `steer_ratio = 0` (per-vehicle lock off).
pub fn vehicle_steer(raw_lock: Option<f32>, mass_kg: Option<f32>, s: &Settings) -> Option<(VehicleSteer, LockUnit)> {
    if !(s.steer_ratio > 0.0) {
        return None;
    }
    let (lock_deg, unit) = game_lock_deg(raw_lock?, s.steer_lock_default_deg);
    Some((VehicleSteer { lock_deg, ratio: steer_ratio(mass_kg, s) }, unit))
}

/// The wheel rotation from the centre (degrees, each side, as in real cars) that gives the game's full lock:
/// `lock_deg × ratio`, at least 90 (or the whole half-range of a smaller wheel) and at most half of `wheel_range`
/// (then the full lock comes at the wheel's own stop).
pub fn full_lock_wheel_deg(lock_deg: f32, ratio: f32, wheel_range: f32) -> f32 {
    let hi = if wheel_range.is_finite() && wheel_range > 0.0 { wheel_range / 2.0 } else { 90.0 };
    // The 90-degree floor only where the wheel turns that far: the physical half-range wins.
    let lo = hi.min(90.0);
    let want = lock_deg * ratio;
    // NaN or infinite: the wheel's whole range.
    if want.is_finite() {
        want.clamp(lo, hi)
    } else {
        hi
    }
}

/// The steering (-1..1) for the wheel at `wheel_deg` from the centre: linear up to the game's full lock
/// ([`full_lock_wheel_deg`] each side), saturated past it; no dead zone.
pub fn steer_from_wheel(wheel_deg: f32, lock_deg: f32, ratio: f32, wheel_range: f32) -> f32 {
    let half = full_lock_wheel_deg(lock_deg, ratio, wheel_range);
    let v = wheel_deg / half;
    if v.is_nan() {
        0.0
    } else {
        v.clamp(-1.0, 1.0)
    }
}

/// The wheel angle (degrees from the centre) for the steering `s` (-1..1, the wheel's sign): the inverse of
/// [`steer_from_wheel`] inside the full lock, `s` clamped to -1..1, so the angle stays within the full lock and the
/// wheel's range. Not a number: the centre.
pub fn wheel_from_steer(s: f32, lock_deg: f32, ratio: f32, wheel_range: f32) -> f32 {
    if !s.is_finite() {
        return 0.0;
    }
    s.clamp(-1.0, 1.0) * full_lock_wheel_deg(lock_deg, ratio, wheel_range)
}

/// How far (degrees, >= 0) the wheel at `wheel_deg` is past the game's full lock.
pub fn past_lock_deg(wheel_deg: f32, steer: VehicleSteer, wheel_range: f32) -> f32 {
    let half = full_lock_wheel_deg(steer.lock_deg, steer.ratio, wheel_range);
    let past = wheel_deg.abs() - half;
    if past > 0.0 {
        past
    } else {
        0.0
    }
}

/// The wheel's angle from the centre (degrees) for this input.
pub fn wheel_deg(input: &WheelInput, s: &Settings) -> f32 {
    input.steer * s.wheel_range_deg / 2.0
}

fn stick(input: &WheelInput, s: &Settings, steer: Option<VehicleSteer>) -> i16 {
    let angle = wheel_deg(input, s);
    let db = s.center_deadband_deg.max(0.0);
    let a = angle.abs();
    if !(a > db) {
        return 0;
    }
    let st = match steer {
        // Per vehicle: the game's full lock at lock x ratio wheel degrees each side.
        Some(v) => steer_from_wheel(angle, v.lock_deg, v.ratio, s.wheel_range_deg),
        // Phase 1: full stick at steer_lock_deg.
        None => {
            if s.steer_lock_deg <= db {
                return 0;
            }
            ((a - db) / (s.steer_lock_deg - db)).clamp(0.0, 1.0) * angle.signum()
        }
    };
    if st == 0.0 {
        return 0;
    }
    let mapped = s.anti_deadzone + (1.0 - s.anti_deadzone) * st.abs();
    (st.signum() * mapped * 32767.0).round().clamp(-32767.0, 32767.0) as i16
}

/// `consumed` = buttons the shifter owns; they are never forwarded. Not driving (`in_car` false): a neutral pad
/// (no steering, no buttons, no triggers), so on foot the wheel sends nothing. `steer`: the vehicle's steering lock
/// and ratio when known (real wheel), else the phase-1 mapping (`steer_lock_deg`).
pub fn to_pad(input: &WheelInput, s: &Settings, in_car: bool, consumed: u128, steer: Option<VehicleSteer>) -> PadOut {
    if !in_car {
        return PadOut::default();
    }
    let mut pad = PadOut {
        buttons: 0,
        lt: to_byte(input.brake),
        rt: to_byte(input.gas),
        ..PadOut::default()
    };
    pad.lx = stick(input, s, steer);
    for &(n, bit) in &s.buttons {
        let Some(mask) = n.checked_sub(1).and_then(|i| 1u128.checked_shl(u32::from(i))) else {
            continue;
        };
        if input.buttons & mask != 0 && consumed & mask == 0 {
            pad.buttons |= bit;
        }
    }
    pad.buttons |= dpad(input.pov);
    pad
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.wheel_range_deg = 900.0;
        s.steer_lock_deg = 225.0;
        s.anti_deadzone = 0.2;
        s.center_deadband_deg = 0.5;
        s.pedal_deadzone = 0.03;
        s.full_throttle = 100;
        s.axis_steer = AxisMap { axis: Axis::X, invert: false };
        s.axis_gas = AxisMap { axis: Axis::Y, invert: false };
        s.axis_brake = AxisMap { axis: Axis::Rz, invert: true };
        s.axis_clutch = AxisMap { axis: Axis::Z, invert: false };
        s.buttons = vec![(1, 0x1000), (13, 0x1000)];
        s
    }

    fn input(steer: f32, gas: f32) -> WheelInput {
        WheelInput { steer, gas, brake: 0.0, clutch: 0.0, buttons: 0, pov: None }
    }

    fn raw_with(idx: usize, v: i32) -> RawWheel {
        let mut axes = [0; 8];
        axes[idx] = v;
        RawWheel { axes, buttons: 0, pov: None }
    }

    #[test]
    fn resting_pedals_send_nothing() {
        let s = settings();
        let i = to_input(&raw_with(1, (0.02 * 65535.0) as i32), &s);
        assert_eq!(to_pad(&i, &s, true, 0, None).rt, 0);
    }

    #[test]
    fn pedal_rescales_above_deadzone() {
        let s = settings();
        let i = to_input(&raw_with(1, (0.515 * 65535.0) as i32), &s);
        assert!((i.gas - 0.5).abs() < 0.01, "gas = {}", i.gas);
    }

    #[test]
    fn a_throttle_that_stops_short_is_still_full() {
        let mut s = settings();
        s.pedal_deadzone = 0.0;
        s.full_throttle = 90;
        let rt = |v: f32, s: &Settings| {
            let i = to_input(&raw_with(1, (v * 65535.0) as i32), s);
            to_pad(&i, s, true, 0, None).rt
        };
        assert_eq!((rt(0.91, &s), rt(1.0, &s), rt(0.0, &s)), (255, 255, 0));
        assert!((127..=128).contains(&rt(0.45, &s)), "even below it, no step");
        s.full_throttle = 100;
        assert!(rt(0.97, &s) < 255);
        let brake = to_input(&raw_with(5, (0.09 * 65535.0) as i32), &s).brake;
        assert!((brake - 0.91).abs() < 0.01, "the brake keeps its whole travel: {brake}");
    }

    #[test]
    fn steering_reaches_full_stick_at_lock() {
        let s = settings();
        assert_eq!(to_pad(&input(0.5, 0.0), &s, true, 0, None).lx, 32767);
        let lx = to_pad(&input(-0.25, 0.0), &s, true, 0, None).lx;
        // deadband 0.5: st = (112.5 - 0.5) / (225 - 0.5)
        let want = -(0.2 + 0.8 * (112.0 / 224.5)) * 32767.0;
        assert!((f32::from(lx) - want).abs() < 2.0, "lx = {lx}");
    }

    #[test]
    fn small_turn_jumps_past_game_deadzone() {
        let s = settings();
        let lx = to_pad(&input(0.002, 0.0), &s, true, 0, None).lx;
        assert!(f32::from(lx) >= 0.2 * 32767.0, "lx = {lx}");
    }

    #[test]
    fn center_noise_gives_zero() {
        let s = settings();
        assert_eq!(to_pad(&input(0.3 / 450.0, 0.0), &s, true, 0, None).lx, 0);
        assert_eq!(to_pad(&input(-0.3 / 450.0, 0.0), &s, true, 0, None).lx, 0);
    }

    #[test]
    fn just_past_deadband_starts_at_anti_deadzone() {
        let s = settings();
        let lx = f32::from(to_pad(&input(0.6 / 450.0, 0.0), &s, true, 0, None).lx);
        assert!((lx - 0.2 * 32767.0).abs() < 0.01 * 0.2 * 32767.0, "lx = {lx}");
    }

    #[test]
    fn inverted_steer() {
        let mut s = settings();
        s.axis_steer.invert = true;
        assert!(to_input(&raw_with(0, 65535), &s).steer < -0.99);
    }

    #[test]
    fn on_foot_no_steer_no_buttons() {
        let s = settings();
        let mut i = input(0.3, 1.0);
        i.buttons = 1;
        i.pov = Some(0);
        let p = to_pad(&i, &s, false, 0, None);
        assert_eq!(p, PadOut::default(), "on foot the wheel sends nothing, pedals included");
        assert_ne!(to_pad(&i, &s, true, 0, None).buttons, 0);
    }

    #[test]
    fn consumed_buttons_never_forwarded() {
        let s = settings();
        let mut i = input(0.0, 0.0);
        i.buttons = 1 << 12;
        assert_eq!(to_pad(&i, &s, true, 1 << 12, None).buttons & 0x1000, 0);
        assert_eq!(to_pad(&i, &s, true, 0, None).buttons & 0x1000, 0x1000);
    }

    #[test]
    fn inverted_axis() {
        let s = settings();
        assert_eq!(to_input(&raw_with(5, 0), &s).brake, 1.0);
        assert_eq!(to_input(&raw_with(5, 65535), &s).brake, 0.0);
    }

    #[test]
    fn pov_to_dpad() {
        assert_eq!(dpad(None), 0);
        assert_eq!(dpad(Some(0xFFFF)), 0);
        assert_eq!(dpad(Some(0)), DPAD_UP);
        assert_eq!(dpad(Some(4500)), DPAD_UP | DPAD_RIGHT);
        assert_eq!(dpad(Some(9000)), DPAD_RIGHT);
        assert_eq!(dpad(Some(18000)), DPAD_DOWN);
        assert_eq!(dpad(Some(22500)), DPAD_DOWN | DPAD_LEFT);
        assert_eq!(dpad(Some(27000)), DPAD_LEFT);
        assert_eq!(dpad(Some(31500)), DPAD_UP | DPAD_LEFT);
    }

    #[test]
    fn axis_none_is_zero_and_rt_rounds() {
        let mut s = settings();
        s.axis_steer = AxisMap { axis: Axis::None, invert: false };
        assert_eq!(to_input(&raw_with(0, 65535), &s).steer, 0.0);
        assert_eq!(to_pad(&input(0.0, 0.5), &s, true, 0, None).rt, 128);
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn small_car_reaches_full_lock_at_lock_times_ratio() {
        // A small-lock sports car: 25 deg x 15 = 375 deg each side, inside the 900-deg wheel.
        assert!(close(full_lock_wheel_deg(25.0, 15.0, 900.0), 375.0));
        assert!(close(steer_from_wheel(187.5, 25.0, 15.0, 900.0), 0.5));
        assert!(close(steer_from_wheel(-187.5, 25.0, 15.0, 900.0), -0.5));
        assert!(close(steer_from_wheel(375.0, 25.0, 15.0, 900.0), 1.0));
        assert!(close(steer_from_wheel(420.0, 25.0, 15.0, 900.0), 1.0), "saturates past the lock");
        assert!(close(steer_from_wheel(-450.0, 25.0, 15.0, 900.0), -1.0));
        assert!(close(steer_from_wheel(1.0, 25.0, 15.0, 900.0), 1.0 / 375.0), "no dead zone");
        assert_eq!(steer_from_wheel(0.0, 25.0, 15.0, 900.0), 0.0);
        // A typical car: 40 x 15 = 600 > 450: full lock at the 900-deg wheel's stop.
        assert!(close(full_lock_wheel_deg(40.0, 15.0, 900.0), 450.0));
    }

    #[test]
    fn bus_needs_the_whole_wheel() {
        // 50 deg x 22 = 1100 deg each side: more than the wheel has, so the full lock is at its stop (450 deg).
        assert!(close(full_lock_wheel_deg(50.0, 22.0, 900.0), 450.0));
        assert!(close(steer_from_wheel(225.0, 50.0, 22.0, 900.0), 0.5));
        assert!(close(steer_from_wheel(450.0, 50.0, 22.0, 900.0), 1.0));
    }

    #[test]
    fn a_wheel_range_smaller_than_needed_puts_full_lock_at_its_stop() {
        // 40 x 15 = 600 > 270: full lock at 270 deg, the 540-deg wheel's stop.
        assert!(close(full_lock_wheel_deg(40.0, 15.0, 540.0), 270.0));
        assert!(close(steer_from_wheel(270.0, 40.0, 15.0, 540.0), 1.0));
        assert!(close(steer_from_wheel(135.0, 40.0, 15.0, 540.0), 0.5));
    }

    #[test]
    fn a_tiny_lock_still_takes_half_a_turn() {
        // 5 x 15 = 75 < 90: at least 90 deg each side.
        assert!(close(full_lock_wheel_deg(5.0, 15.0, 900.0), 90.0));
        assert!(close(steer_from_wheel(45.0, 5.0, 15.0, 900.0), 0.5));
    }

    #[test]
    fn a_wheel_under_180_degrees_keeps_its_own_half_range() {
        // A 120-deg wheel turns 60 each side: the 90-deg floor would put full lock beyond its stop.
        assert!(close(full_lock_wheel_deg(5.0, 15.0, 120.0), 60.0));
        assert!(close(full_lock_wheel_deg(2.0, 15.0, 120.0), 60.0));
        assert!(close(full_lock_wheel_deg(40.0, 15.0, 120.0), 60.0));
        assert!(close(steer_from_wheel(60.0, 5.0, 15.0, 120.0), 1.0), "full lock reachable");
        assert!(close(steer_from_wheel(30.0, 5.0, 15.0, 120.0), 0.5));
    }

    #[test]
    fn nonsense_never_panics_nor_returns_nan() {
        for (w, l, r, range) in [
            (f32::NAN, 40.0, 15.0, 900.0),
            (100.0, f32::NAN, 15.0, 900.0),
            (100.0, 40.0, f32::INFINITY, 900.0),
            (100.0, 0.0, 0.0, 900.0),
            (100.0, 40.0, 15.0, f32::NAN),
            (100.0, 40.0, 15.0, 0.0),
        ] {
            let v = steer_from_wheel(w, l, r, range);
            assert!(v.is_finite() && (-1.0..=1.0).contains(&v), "{w} {l} {r} {range}: {v}");
        }
        assert!(close(steer_from_wheel(45.0, f32::NAN, 15.0, 900.0), 0.1), "NaN lock: full lock at the wheel's stop");
    }

    #[test]
    fn the_game_lock_reading_is_radians_or_degrees_or_the_default() {
        let (d, u) = game_lock_deg(0.6981, 40.0);
        assert_eq!(u, LockUnit::Radians);
        assert!((d - 40.0).abs() < 0.01, "{d}");
        assert_eq!(game_lock_deg(0.17, 40.0).1, LockUnit::Radians);
        assert_eq!(game_lock_deg(1.4, 40.0).1, LockUnit::Radians);
        assert_eq!(game_lock_deg(35.0, 40.0), (35.0, LockUnit::Degrees));
        assert_eq!(game_lock_deg(10.0, 40.0), (10.0, LockUnit::Degrees));
        assert_eq!(game_lock_deg(80.0, 40.0), (80.0, LockUnit::Degrees));
        for bad in [0.0, 0.1, 1.5, 9.9, 80.5, 400.0, -0.7, f32::NAN, f32::INFINITY] {
            assert_eq!(game_lock_deg(bad, 42.0), (42.0, LockUnit::Default), "{bad}");
        }
    }

    #[test]
    fn missing_lock_keeps_the_phase_one_mapping() {
        let s = settings();
        assert_eq!(vehicle_steer(None, None, &s), None, "no reading: phase 1");
        // A reading out of range: the default lock (40 deg), per vehicle.
        let v = vehicle_steer(Some(7.0), None, &s);
        assert_eq!(v, Some((VehicleSteer { lock_deg: 40.0, ratio: 15.0 }, LockUnit::Default)));
        let v = vehicle_steer(Some(0.5236), None, &s);
        assert!(v.is_some_and(|(v, u)| (v.lock_deg - 30.0).abs() < 0.01 && u == LockUnit::Radians), "{v:?}");
        // steer_ratio = 0: per-vehicle lock off.
        let mut off = settings();
        off.steer_ratio = 0.0;
        assert_eq!(vehicle_steer(Some(0.6), None, &off), None);
    }

    #[test]
    fn heavy_ratio_only_once_mass_is_known() {
        let s = settings();
        assert_eq!(steer_ratio(None, &s), 15.0, "mass unknown: steer_ratio");
        assert_eq!(steer_ratio(Some(1400.0), &s), 15.0);
        assert_eq!(steer_ratio(Some(3500.0), &s), 22.0);
        assert_eq!(steer_ratio(Some(f32::NAN), &s), 15.0);
        assert_eq!(vehicle_steer(Some(0.7), Some(9000.0), &s).map(|v| v.0.ratio), Some(22.0));
    }

    #[test]
    fn per_vehicle_lock_drives_the_stick_with_anti_deadzone() {
        let s = settings();
        let v = VehicleSteer { lock_deg: 25.0, ratio: 15.0 };
        // 187.5 of 450 deg on a 375-deg-each-side car: half lock -> 0.2 + 0.8 * 0.5.
        let lx = f32::from(to_pad(&input(187.5 / 450.0, 0.0), &s, true, 0, Some(v)).lx);
        assert!((lx - 0.6 * 32767.0).abs() < 2.0, "lx = {lx}");
        assert_eq!(to_pad(&input(400.0 / 450.0, 0.0), &s, true, 0, Some(v)).lx, 32767, "saturated past the lock");
        assert_eq!(to_pad(&input(-1.0, 0.0), &s, true, 0, Some(v)).lx, -32767);
        assert_eq!(to_pad(&input(0.3 / 450.0, 0.0), &s, true, 0, Some(v)).lx, 0, "centre noise still hidden");
        assert_eq!(to_pad(&input(0.3, 0.0), &s, false, 0, Some(v)), PadOut::default(), "on foot: nothing");
    }

    #[test]
    fn past_the_lock_in_degrees() {
        let v = VehicleSteer { lock_deg: 25.0, ratio: 15.0 };
        assert_eq!(past_lock_deg(200.0, v, 900.0), 0.0);
        assert!(close(past_lock_deg(405.0, v, 900.0), 30.0));
        assert!(close(past_lock_deg(-395.0, v, 900.0), 20.0));
        // Full lock at the wheel's stop: never past.
        assert_eq!(past_lock_deg(450.0, VehicleSteer { lock_deg: 40.0, ratio: 15.0 }, 900.0), 0.0);
        assert_eq!(past_lock_deg(f32::NAN, v, 900.0), 0.0);
    }

    #[test]
    fn wheel_from_steer_is_the_inverse_of_steer_from_wheel_and_clamped() {
        // 25 deg x 15: 375 wheel deg each side.
        for deg in [-375.0, -187.5, -10.0, 0.0, 3.0, 187.5, 375.0] {
            let s = steer_from_wheel(deg, 25.0, 15.0, 900.0);
            assert!(close(wheel_from_steer(s, 25.0, 15.0, 900.0), deg), "{deg}");
        }
        assert!(close(wheel_from_steer(0.5, 25.0, 15.0, 900.0), 187.5));
        assert!(close(wheel_from_steer(-1.0, 25.0, 15.0, 900.0), -375.0), "left: negative");
        assert!(close(wheel_from_steer(1.7, 25.0, 15.0, 900.0), 375.0), "past the lock: the lock");
        // A lock x ratio over the wheel's half range: the wheel's own stop.
        assert!(close(wheel_from_steer(1.0, 40.0, 15.0, 900.0), 450.0));
        assert!(close(wheel_from_steer(-3.0, 40.0, 15.0, 270.0), -135.0), "a 270-deg wheel");
        assert_eq!(wheel_from_steer(f32::NAN, 25.0, 15.0, 900.0), 0.0);
        assert_eq!(wheel_from_steer(f32::INFINITY, 25.0, 15.0, 900.0), 0.0);
    }
}
