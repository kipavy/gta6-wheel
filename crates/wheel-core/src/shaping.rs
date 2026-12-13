//! Raw wheel state -> normalised input -> virtual pad.
use crate::settings::{Axis, AxisMap, Settings};
use crate::types::{PadOut, RawWheel, WheelInput};

pub const DPAD_UP: u16 = 0x1;
pub const DPAD_DOWN: u16 = 0x2;
pub const DPAD_LEFT: u16 = 0x4;
pub const DPAD_RIGHT: u16 = 0x8;

fn axis_index(a: Axis) -> Option<usize> {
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

fn pedal(raw: &RawWheel, m: AxisMap, deadzone: f32) -> f32 {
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
        gas: pedal(raw, s.axis_gas, s.pedal_deadzone),
        brake: pedal(raw, s.axis_brake, s.pedal_deadzone),
        clutch: pedal(raw, s.axis_clutch, s.pedal_deadzone),
        buttons: raw.buttons,
        pov: raw.pov,
    }
}

fn dpad(pov: Option<u16>) -> u16 {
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

fn stick(input: &WheelInput, s: &Settings) -> i16 {
    let angle = input.steer * s.wheel_range_deg / 2.0;
    let db = s.center_deadband_deg.max(0.0);
    let a = angle.abs();
    if !(a > db) || s.steer_lock_deg <= db {
        return 0;
    }
    let st = ((a - db) / (s.steer_lock_deg - db)).clamp(0.0, 1.0) * angle.signum();
    let mapped = s.anti_deadzone + (1.0 - s.anti_deadzone) * st.abs();
    (st.signum() * mapped * 32767.0).round().clamp(-32767.0, 32767.0) as i16
}

/// `consumed` = buttons the shifter owns; they are never forwarded. Not driving (`in_car` false): a neutral pad
/// (no steering, no buttons, no triggers), so on foot the wheel sends nothing.
pub fn to_pad(input: &WheelInput, s: &Settings, in_car: bool, consumed: u128) -> PadOut {
    if !in_car {
        return PadOut::default();
    }
    let mut pad = PadOut {
        buttons: 0,
        lt: to_byte(input.brake),
        rt: to_byte(input.gas),
        ..PadOut::default()
    };
    pad.lx = stick(input, s);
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
        assert_eq!(to_pad(&i, &s, true, 0).rt, 0);
    }

    #[test]
    fn pedal_rescales_above_deadzone() {
        let s = settings();
        let i = to_input(&raw_with(1, (0.515 * 65535.0) as i32), &s);
        assert!((i.gas - 0.5).abs() < 0.01, "gas = {}", i.gas);
    }

    #[test]
    fn steering_reaches_full_stick_at_lock() {
        let s = settings();
        assert_eq!(to_pad(&input(0.5, 0.0), &s, true, 0).lx, 32767);
        let lx = to_pad(&input(-0.25, 0.0), &s, true, 0).lx;
        // deadband 0.5: st = (112.5 - 0.5) / (225 - 0.5)
        let want = -(0.2 + 0.8 * (112.0 / 224.5)) * 32767.0;
        assert!((f32::from(lx) - want).abs() < 2.0, "lx = {lx}");
    }

    #[test]
    fn small_turn_jumps_past_game_deadzone() {
        let s = settings();
        let lx = to_pad(&input(0.002, 0.0), &s, true, 0).lx;
        assert!(f32::from(lx) >= 0.2 * 32767.0, "lx = {lx}");
    }

    #[test]
    fn center_noise_gives_zero() {
        let s = settings();
        assert_eq!(to_pad(&input(0.3 / 450.0, 0.0), &s, true, 0).lx, 0);
        assert_eq!(to_pad(&input(-0.3 / 450.0, 0.0), &s, true, 0).lx, 0);
    }

    #[test]
    fn just_past_deadband_starts_at_anti_deadzone() {
        let s = settings();
        let lx = f32::from(to_pad(&input(0.6 / 450.0, 0.0), &s, true, 0).lx);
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
        let p = to_pad(&i, &s, false, 0);
        assert_eq!(p, PadOut::default(), "on foot the wheel sends nothing, pedals included");
        assert_ne!(to_pad(&i, &s, true, 0).buttons, 0);
    }

    #[test]
    fn consumed_buttons_never_forwarded() {
        let s = settings();
        let mut i = input(0.0, 0.0);
        i.buttons = 1 << 12;
        assert_eq!(to_pad(&i, &s, true, 1 << 12).buttons & 0x1000, 0);
        assert_eq!(to_pad(&i, &s, true, 0).buttons & 0x1000, 0x1000);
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
        assert_eq!(to_pad(&input(0.0, 0.5), &s, true, 0).rt, 128);
    }
}
