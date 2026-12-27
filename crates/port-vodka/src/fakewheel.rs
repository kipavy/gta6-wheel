//! Pad + keyboard as a wheel, for testing without a wheel (`fake_wheel = 1`).
//!
//! The pad in slot 0 (read through the original `XInputGetState`, so hiding the slot from the game does not
//! hide it from us; on VODKA's SDL path, the first real SDL pad's raw values from the SDL wrapper, before masking)
//! and the keyboard become a [`RawWheel`]; [`settings`] lays a synthetic mapping over the
//! user's settings so the same shaping and shifter code runs as for a real wheel.
//!
//! Axes: X = steering from the pad's LX (full deflection = full physical range, i.e. +-`wheel_range_deg`/2,
//! after a small stick dead zone), Y = gas from RT, Rz = brake from LT, Slider0 = clutch (LB held = 1.0).
//!
//! Keyboard driving (no pad needed; only while driving a car, like the digits):
//!
//! | key | axis                                                                  |
//! |-----|-----------------------------------------------------------------------|
//! | `U` | gas full (Y = 65535; the max of it and RT)                            |
//! | `N` | brake full (Rz = 65535; the max of it and LT)                         |
//! | `Y` | steer left, 40% of full deflection (wins over the stick)              |
//! | `O` | steer right, 40% of full deflection (`Y` and `O` together: the stick) |
//!
//! A held driving key counts as input read ([`FakeWheel::pad_read`]) even with no pad on the slot.
//!
//! Internal button numbers (1-based, bit n-1 of `RawWheel::buttons`):
//!
//! | n     | source                        | mapped to                    |
//! |-------|-------------------------------|------------------------------|
//! | 1..4  | pad A, B, X, Y                | pad A, B, X, Y               |
//! | 5..9  | pad RB, L3, R3, Menu, View    | the same pad buttons         |
//! | 10    | key `9` or numpad 9 (latched) | shifter reverse              |
//! | 11..16| keys `1`..`6`, numpad 1..6    | shifter positions 1..6       |
//! | 17    | Page Up                       | paddle up                    |
//! | 18    | Page Down                     | paddle down                  |
//! | 19    | `fake_mode_key` (Insert)      | mode combo                   |
//!
//! While driving, the pad's slot is hidden from the game and the virtual pad is that pad passed through
//! ([`pass_through`]): only LX, LT, RT (and LB, cleared) are the fake wheel's.
//!
//! Key `0` (or numpad 0, NumLock on) releases the latched position (neutral). Digits and the mode key count only
//! while the player drives a car ([`FakeWheel::set_in_car`]); until the first digit after getting in, the
//! H-pattern drives as an automatic ([`FakeWheel::gear_command`]); after the test pilot lets go it is in neutral
//! ([`FakeWheel::release_latch`]). The pad's d-pad becomes the hat. Keys are only
//! read while the game window is focused.

use wheel_core::settings::{Axis, AxisMap, Settings};
use wheel_core::types::{GearCommand, PadOut, RawWheel};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::xinput_hook;

pub const BTN_A: u8 = 1;
pub const BTN_B: u8 = 2;
pub const BTN_X: u8 = 3;
pub const BTN_Y: u8 = 4;
pub const BTN_RB: u8 = 5;
pub const BTN_L3: u8 = 6;
pub const BTN_R3: u8 = 7;
pub const BTN_MENU: u8 = 8;
pub const BTN_VIEW: u8 = 9;
pub const BTN_REVERSE: u8 = 10;
/// Gear n (1..=6) is button `BTN_GEAR0 + n`.
pub const BTN_GEAR0: u8 = 10;
pub const BTN_PADDLE_UP: u8 = 17;
pub const BTN_PADDLE_DOWN: u8 = 18;
pub const BTN_MODE: u8 = 19;
/// The driving assists' buttons: keys J (cruise control), K (speed limiter) and L (launch control, held).
pub const BTN_CRUISE: u8 = 20;
pub const BTN_LIMITER: u8 = 21;
pub const BTN_LAUNCH: u8 = 22;

const VK_PRIOR: i32 = 0x21;
const VK_NEXT: i32 = 0x22;
/// `VK_NUMPAD0`; numpad n is `VK_NUMPAD0 + n`.
const VK_NUMPAD0: i32 = 0x60;
/// Keyboard driving (in the car): gas, brake, steer left, steer right.
/// The clutch from the keyboard (End), with LB.
const VK_CLUTCH: i32 = 0x23;
/// The clutch held part-way (B, in the car), at the default bite point: to try `clutch_bite` without a pedal.
const VK_HALF_CLUTCH: i32 = b'B' as i32;
const HALF_CLUTCH: i32 = 30_500;
const VK_GAS: i32 = b'U' as i32;
const VK_BRAKE: i32 = b'N' as i32;
const VK_LEFT: i32 = b'Y' as i32;
const VK_RIGHT: i32 = b'O' as i32;
/// The steering keys' deflection (fraction of full, on [`steer_axis`]'s scale).
const KEY_STEER: f32 = 0.4;

const XI_UP: u16 = 0x0001;
const XI_DOWN: u16 = 0x0002;
const XI_LEFT: u16 = 0x0004;
const XI_RIGHT: u16 = 0x0008;
const XI_MENU: u16 = 0x0010;
const XI_VIEW: u16 = 0x0020;
const XI_L3: u16 = 0x0040;
const XI_R3: u16 = 0x0080;
const XI_LB: u16 = 0x0100;
const XI_RB: u16 = 0x0200;
const XI_A: u16 = 0x1000;
const XI_B: u16 = 0x2000;
const XI_X: u16 = 0x4000;
const XI_Y: u16 = 0x8000;

/// Pad button -> internal button, passed through.
const PASS: [(u16, u8); 9] = [
    (XI_A, BTN_A),
    (XI_B, BTN_B),
    (XI_X, BTN_X),
    (XI_Y, BTN_Y),
    (XI_RB, BTN_RB),
    (XI_L3, BTN_L3),
    (XI_R3, BTN_R3),
    (XI_MENU, BTN_MENU),
    (XI_VIEW, BTN_VIEW),
];

/// Stick values within this of the centre count as centred. A pad stick rests a few hundred units off
/// centre; with full deflection = full physical range (4x the default steering lock) and `anti_deadzone`,
/// that noise alone would steer ~20%. Past it the stick is rescaled, so full deflection is still full range.
const STICK_DEADZONE: f32 = 2500.0;

fn bit(n: u8) -> u128 {
    1u128 << (n - 1)
}

/// The user's settings with the fake wheel's axes and buttons.
pub fn settings(user: &Settings) -> Settings {
    let mut s = user.clone();
    let am = |axis| AxisMap { axis, invert: false };
    s.axis_steer = am(Axis::X);
    s.axis_gas = am(Axis::Y);
    s.axis_brake = am(Axis::Rz);
    s.axis_clutch = am(Axis::Slider0);
    // The pad is every device at once.
    s.pedals_device = String::new();
    s.shifter_device = String::new();
    s.handbrake_device = String::new();
    s.axis_handbrake = am(Axis::None);
    s.handbrake_button = 0;
    s.full_throttle = 100;
    s.indicator_device = String::new();
    (s.indicator_left, s.indicator_right, s.indicator_neutral) = (0, 0, 0);
    s.shifter = [
        BTN_REVERSE,
        BTN_GEAR0 + 1,
        BTN_GEAR0 + 2,
        BTN_GEAR0 + 3,
        BTN_GEAR0 + 4,
        BTN_GEAR0 + 5,
        BTN_GEAR0 + 6,
    ];
    s.paddle_up = BTN_PADDLE_UP;
    s.paddle_down = BTN_PADDLE_DOWN;
    s.mode_combo = vec![BTN_MODE];
    s.cruise_button = BTN_CRUISE;
    s.limiter_button = BTN_LIMITER;
    s.launch_button = BTN_LAUNCH;
    s.buttons = PASS.iter().map(|&(xi, n)| (n, xi)).collect();
    s
}

fn steer_axis(lx: i16) -> i32 {
    let x = f32::from(lx).clamp(-32767.0, 32767.0);
    let s = if x.abs() <= STICK_DEADZONE {
        0.0
    } else {
        x.signum() * (x.abs() - STICK_DEADZONE) / (32767.0 - STICK_DEADZONE)
    };
    deflection_axis(s)
}

/// A deflection in -1..=1 (full left..full right) as the X axis.
fn deflection_axis(s: f32) -> i32 {
    (32767.5 + s * 32767.5).round().clamp(0.0, 65535.0) as i32
}

fn pov(buttons: u16) -> Option<u16> {
    let up = buttons & XI_UP != 0;
    let down = buttons & XI_DOWN != 0;
    let left = buttons & XI_LEFT != 0;
    let right = buttons & XI_RIGHT != 0;
    match (up && !down, down && !up, left && !right, right && !left) {
        (true, _, false, false) => Some(0),
        (true, _, _, true) => Some(4500),
        (_, false, false, true) => Some(9000),
        (_, true, _, true) => Some(13500),
        (_, true, false, false) => Some(18000),
        (_, true, true, _) => Some(22500),
        (false, false, true, _) => Some(27000),
        (true, _, true, _) => Some(31500),
        _ => None,
    }
}

/// The virtual pad while driving in fake-wheel mode: the real pad (`real`, the hidden slot) passed through, with
/// only what the fake wheel takes from it replaced by the wheel's pad (`wheel`): LX (steering, shaped), LT and RT
/// (the pedals, routed by gear), and LB cleared (the clutch). LY, the right stick, the d-pad and every other
/// button reach the game as they are (minigames, camera).
pub fn pass_through(real: PadOut, wheel: PadOut) -> PadOut {
    PadOut { buttons: real.buttons & !XI_LB, lt: wheel.lt, rt: wheel.rt, lx: wheel.lx, ..real }
}

/// The fake wheel; keeps the latched shifter position.
#[derive(Default)]
pub struct FakeWheel {
    /// -1 reverse, 1..=6, `None` neutral.
    latched: Option<i32>,
    /// A digit was pressed since the player got in (until then the H-pattern drives as an automatic).
    touched: bool,
    /// The player drives a car (digits are read only then).
    in_car: bool,
    /// The real pad as last read.
    real: PadOut,
    /// The last read had a pad: the XInput state read OK on the slot, or the SDL path's real pad given.
    pad_read: bool,
    /// The last compose had a driving key (`U`, `N`, `Y`, `O`) held in the car.
    keys_drove: bool,
}

impl FakeWheel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The real pad as last read (for [`pass_through`]).
    pub fn real(&self) -> PadOut {
        self.real
    }

    /// Whether the player drives a car. Getting in or out resets the latch to "none": no position, and the
    /// H-pattern drives as an automatic until the first digit.
    pub fn set_in_car(&mut self, in_car: bool) {
        if in_car != self.in_car {
            self.in_car = in_car;
            self.latched = None;
            self.touched = false;
        }
    }

    /// When the test pilot lets go: the driver's keys as they are now, not as they were before the test (run 7b: the
    /// game's own automatic took over and showed R, 12 ms after the pilot left the car in N). No gear key is held
    /// (any key stops the test), so the H-gate is in neutral (`Hold(0)`), as the pilot left it, until a digit.
    pub fn release_latch(&mut self) {
        self.latched = None;
        self.touched = true;
    }

    /// The gear command to send: an H-pattern `Hold` becomes `Automatic` until a digit is pressed in the car (a
    /// keyboard has no lever position to start from; a real H-shifter has one).
    pub fn gear_command(&self, cmd: GearCommand) -> GearCommand {
        match cmd {
            GearCommand::Hold(_) if !self.touched => GearCommand::Automatic,
            cmd => cmd,
        }
    }

    /// Reads the pad in `slot` and, while `focused`, the keyboard (`mode_key`: the gear-mode key's
    /// virtual-key code).
    pub fn read(&mut self, slot: u32, focused: bool, mode_key: u8) -> RawWheel {
        let state = xinput_hook::real_state(slot);
        let pad = state
            .map(|st| PadOut { buttons: st.buttons, lt: st.lt, rt: st.rt, lx: st.lx, ly: st.ly, rx: st.rx, ry: st.ry })
            .unwrap_or_default();
        let raw = self.read_pad(pad, focused, mode_key);
        // Keyboard driving is the player's input too, pad or not.
        self.pad_read = state.is_some() || self.keys_drove;
        raw
    }

    /// Whether the last [`read`](Self::read) found a pad on the slot or a driving key held in the car (or
    /// [`read_pad`](Self::read_pad) was given one): with neither the wheel reads centred, which is not the player's
    /// input.
    pub fn pad_read(&self) -> bool {
        self.pad_read
    }

    /// As [`read`](Self::read) with the pad already read (on VODKA's SDL path: the first real SDL pad's raw values,
    /// before masking).
    pub fn read_pad(&mut self, pad: PadOut, focused: bool, mode_key: u8) -> RawWheel {
        self.pad_read = true;
        let key_down = |vk: i32| {
            // SAFETY: plain key-state query, no pointers.
            focused && unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000 != 0
        };
        self.compose(pad, mode_key, &key_down)
    }

    pub(crate) fn compose(&mut self, pad: PadOut, mode_key: u8, key_down: &dyn Fn(i32) -> bool) -> RawWheel {
        self.real = pad;
        // The top row (`1`..`6` on any layout: AZERTY's `&é"'(-` keys are the same virtual keys) or the numpad.
        let digit = |d: u8| self.in_car && (key_down(i32::from(b'0' + d)) || key_down(VK_NUMPAD0 + i32::from(d)));
        let pressed = if digit(0) {
            Some(None)
        } else if digit(9) {
            Some(Some(-1))
        } else {
            (1..=6u8).find(|&g| digit(g)).map(|g| Some(i32::from(g)))
        };
        if let Some(latch) = pressed {
            self.latched = latch;
            self.touched = true;
        }
        let mut buttons = PASS
            .iter()
            .filter(|&&(xi, _)| pad.buttons & xi != 0)
            .fold(0u128, |m, &(_, n)| m | bit(n));
        buttons |= match self.latched {
            Some(-1) => bit(BTN_REVERSE),
            Some(g @ 1..=6) => bit(BTN_GEAR0 + g as u8),
            _ => 0,
        };
        for (vk, n) in [(VK_PRIOR, BTN_PADDLE_UP), (VK_NEXT, BTN_PADDLE_DOWN), (i32::from(mode_key), BTN_MODE)] {
            // The mode key, like the digits, only while driving (on foot it is free for other mods).
            if key_down(vk) && (n != BTN_MODE || self.in_car) {
                buttons |= bit(n);
            }
        }
        for (key, n) in [(b'J', BTN_CRUISE), (b'K', BTN_LIMITER), (b'L', BTN_LAUNCH)] {
            if self.in_car && key_down(i32::from(key)) {
                buttons |= bit(n);
            }
        }
        let clutch = if pad.buttons & XI_LB != 0 || (self.in_car && key_down(VK_CLUTCH)) { 65535 } else if self.in_car && key_down(VK_HALF_CLUTCH) { HALF_CLUTCH } else { 0 };
        // Keyboard driving, in the car only: full gas / brake (max with the triggers), steering keys over the stick.
        let drive_key = |vk: i32| self.in_car && key_down(vk);
        let (gas_key, brake_key, left, right) =
            (drive_key(VK_GAS), drive_key(VK_BRAKE), drive_key(VK_LEFT), drive_key(VK_RIGHT));
        self.keys_drove = gas_key || brake_key || left || right;
        let gas = if gas_key { 65535 } else { i32::from(pad.rt) * 257 };
        let brake = if brake_key { 65535 } else { i32::from(pad.lt) * 257 };
        let steer = match (left, right) {
            (true, false) => deflection_axis(-KEY_STEER),
            (false, true) => deflection_axis(KEY_STEER),
            _ => steer_axis(pad.lx),
        };
        RawWheel {
            axes: [steer, gas, 0, 0, 0, brake, clutch, 0],
            buttons,
            pov: pov(pad.buttons),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wheel_core::shaping::{to_input, to_pad};
    use wheel_core::shifter::Shifter;
    use wheel_core::types::{GearCommand, GearMode};

    const INSERT: u8 = wheel_core::settings::VK_INSERT;

    #[test]
    fn h_pattern_is_automatic_until_a_digit_in_the_car() {
        let s = settings(&Settings::default());
        let mut shifter = Shifter::new(GearMode::HPattern);
        let mut f = FakeWheel::new();
        let pad = PadOut::default();
        let mut cmd = |f: &mut FakeWheel, key: Option<u8>| {
            let raw = f.compose(pad, INSERT, &|vk| key.is_some_and(|k| vk == i32::from(k)));
            f.gear_command(shifter.update(&to_input(&raw, &s), &s).command)
        };
        // On foot a digit is not read.
        assert_eq!(cmd(&mut f, Some(b'3')), GearCommand::Automatic);
        // In the car, no position yet: automatic (not neutral, which would cut the drive).
        f.set_in_car(true);
        assert_eq!(cmd(&mut f, None), GearCommand::Automatic);
        assert_eq!(cmd(&mut f, None), GearCommand::Automatic);
        // The first digit takes over, and stays.
        assert_eq!(cmd(&mut f, Some(b'2')), GearCommand::Hold(2));
        assert_eq!(cmd(&mut f, None), GearCommand::Hold(2));
        assert_eq!(cmd(&mut f, Some(b'0')), GearCommand::Hold(0), "0 is neutral once touched");
        // Out of the car: the latch resets; back in, automatic again.
        f.set_in_car(false);
        f.set_in_car(true);
        assert_eq!(cmd(&mut f, None), GearCommand::Automatic);
        assert_eq!(f.latched, None);
        assert_eq!(cmd(&mut f, Some(b'9')), GearCommand::Hold(-1));
        // Released (the test pilot let go): the keys as they are now, no gear key held: the H-gate in neutral (not
        // the old reverse, not the game's automatic), until a digit.
        f.release_latch();
        assert_eq!(cmd(&mut f, None), GearCommand::Hold(0));
        assert_eq!(cmd(&mut f, None), GearCommand::Hold(0));
        assert_eq!(cmd(&mut f, Some(b'4')), GearCommand::Hold(4));
        // Released before any digit in this car: neutral too.
        let mut g = FakeWheel::new();
        g.set_in_car(true);
        assert_eq!(cmd(&mut g, None), GearCommand::Automatic);
        g.release_latch();
        assert_eq!(cmd(&mut g, None), GearCommand::Hold(0));
        // Out of the car and back in: automatic until a digit, as for any new seating.
        g.set_in_car(false);
        g.set_in_car(true);
        assert_eq!(cmd(&mut g, None), GearCommand::Automatic);
        // Sequential and automatic commands pass untouched.
        let fresh = FakeWheel::new();
        assert_eq!(fresh.gear_command(GearCommand::Sequential(1)), GearCommand::Sequential(1));
        assert_eq!(fresh.gear_command(GearCommand::Automatic), GearCommand::Automatic);
    }

    #[test]
    fn numpad_digits_work_like_the_top_row() {
        let mut f = FakeWheel::new();
        f.set_in_car(true);
        let pad = PadOut::default();
        let gears = (1..=6).fold(bit(BTN_REVERSE), |m, g| m | bit(BTN_GEAR0 + g));
        const NUMPAD0: i32 = 0x60;
        for g in 1..=6u8 {
            let raw = f.compose(pad, INSERT, &|vk| vk == NUMPAD0 + i32::from(g));
            assert_eq!(raw.buttons & gears, bit(BTN_GEAR0 + g), "numpad {g}");
        }
        assert_eq!(f.compose(pad, INSERT, &|vk| vk == NUMPAD0 + 9).buttons & gears, bit(BTN_REVERSE), "numpad 9");
        assert_eq!(f.compose(pad, INSERT, &|vk| vk == NUMPAD0).buttons & gears, 0, "numpad 0: neutral");
        // On foot: not read.
        let mut f = FakeWheel::new();
        assert_eq!(f.compose(pad, INSERT, &|vk| vk == NUMPAD0 + 3).buttons & gears, 0);
    }

    #[test]
    fn the_real_pad_passes_through_with_the_wheels_controls_replaced() {
        let real = PadOut {
            buttons: XI_A | XI_LB | XI_UP | XI_RB | XI_Y,
            lt: 40,
            rt: 90,
            lx: 12000,
            ly: -20000,
            rx: 3000,
            ry: -32768,
        };
        let wheel = PadOut { buttons: XI_A | XI_RB | XI_Y | XI_UP, lt: 0, rt: 200, lx: -32767, ..PadOut::default() };
        let p = pass_through(real, wheel);
        assert_eq!((p.lx, p.lt, p.rt), (-32767, 0, 200), "steering and pedals from the wheel");
        assert_eq!((p.ly, p.rx, p.ry), (-20000, 3000, -32768), "LY and the right stick from the pad");
        assert_eq!(p.buttons, XI_A | XI_UP | XI_RB | XI_Y, "LB (the clutch) cleared, the rest as pressed");
        // A button the wheel pad lacks (LB aside) still comes through: View, d-pad down.
        let p = pass_through(PadOut { buttons: XI_VIEW | XI_DOWN, ..PadOut::default() }, PadOut::default());
        assert_eq!(p.buttons, XI_VIEW | XI_DOWN);
    }

    #[test]
    fn compose_keeps_the_real_pad() {
        let mut f = FakeWheel::new();
        let pad = PadOut { buttons: XI_B, ly: 777, rx: -5, ..PadOut::default() };
        f.compose(pad, INSERT, &|_| false);
        assert_eq!(f.real(), pad);
    }

    #[test]
    fn the_mode_key_is_the_setting_not_f11() {
        let mut f = FakeWheel::new();
        let pad = PadOut::default();
        assert_eq!(f.compose(pad, INSERT, &|vk| vk == 0x2D).buttons & bit(BTN_MODE), 0, "not on foot");
        f.set_in_car(true);
        let f11 = f.compose(pad, INSERT, &|vk| vk == 0x7A);
        assert_eq!(f11.buttons & bit(BTN_MODE), 0, "F11 is Kerosene's noclip key");
        assert_ne!(f.compose(pad, INSERT, &|vk| vk == 0x2D).buttons & bit(BTN_MODE), 0);
        assert_ne!(f.compose(pad, 0x24, &|vk| vk == 0x24).buttons & bit(BTN_MODE), 0, "Home when set");
    }

    #[test]
    fn fake_wheel_latches_digits() {
        let mut f = FakeWheel::default();
        f.set_in_car(true);
        let pad = PadOut::default();
        let gears = (1..=6).fold(bit(BTN_REVERSE), |m, g| m | bit(BTN_GEAR0 + g));
        let three = f.compose(pad, INSERT, &|vk| vk == i32::from(b'3'));
        assert_eq!(three.buttons & gears, bit(BTN_GEAR0 + 3));
        let released = f.compose(pad, INSERT, &|_| false);
        assert_eq!(released.buttons & gears, bit(BTN_GEAR0 + 3));
        let nine = f.compose(pad, INSERT, &|vk| vk == i32::from(b'9'));
        assert_eq!(nine.buttons & gears, bit(BTN_REVERSE));
        let zero = f.compose(pad, INSERT, &|vk| vk == i32::from(b'0'));
        assert_eq!(zero.buttons & gears, 0);
        assert_eq!(f.compose(pad, INSERT, &|_| false).buttons & gears, 0);
    }

    #[test]
    fn overlay_drives_the_real_shaping_and_shifter() {
        let s = settings(&Settings::default());
        let mut f = FakeWheel::new();
        f.set_in_car(true);
        let pad = PadOut { buttons: XI_A | XI_LB, rt: 255, lx: 32767, ..PadOut::default() };
        let raw = f.compose(pad, INSERT, &|vk| vk == i32::from(b'2'));
        let input = to_input(&raw, &s);
        assert!(input.steer > 0.999 && input.gas > 0.999 && input.clutch > 0.999, "{input:?}");
        let out = Shifter::new(GearMode::HPattern).update(&input, &s);
        assert_eq!(out.command, GearCommand::Hold(2));
        assert!(out.clutch_disengaged);
        let p = to_pad(&input, &s, true, out.consumed, None);
        assert_eq!((p.lx, p.rt, p.buttons), (32767, 255, XI_A));
    }

    #[test]
    fn keyboard_drives_in_the_car() {
        let mut f = FakeWheel::new();
        let none = PadOut::default();
        let held = |keys: &'static [u8]| move |vk: i32| keys.iter().any(|&k| vk == i32::from(k));
        // On foot: ignored.
        let raw = f.compose(none, INSERT, &held(b"UNYO"));
        assert_eq!((raw.axes[0], raw.axes[1], raw.axes[5]), (32768, 0, 0));
        assert!(!f.keys_drove);
        f.set_in_car(true);
        // Gas and brake full.
        let raw = f.compose(none, INSERT, &held(b"U"));
        assert_eq!((raw.axes[1], raw.axes[5]), (65535, 0));
        assert!(f.keys_drove);
        let raw = f.compose(PadOut { rt: 100, ..none }, INSERT, &held(b"N"));
        assert_eq!((raw.axes[1], raw.axes[5]), (100 * 257, 65535), "brake key, RT kept");
        let raw = f.compose(PadOut { lt: 50, ..none }, INSERT, &|_| false);
        assert_eq!((raw.axes[1], raw.axes[5]), (0, 50 * 257));
        assert!(!f.keys_drove);
        // Steering: 40% of full deflection, the key over the stick.
        let left = f.compose(PadOut { lx: 32767, ..none }, INSERT, &held(b"Y")).axes[0];
        let right = f.compose(PadOut { lx: -32768, ..none }, INSERT, &held(b"O")).axes[0];
        assert_eq!((left, right), (deflection_axis(-0.4), deflection_axis(0.4)));
        assert!((left - 19661).abs() <= 1 && (right - 45874).abs() <= 1, "{left} {right}");
        // Both or neither: the stick.
        assert_eq!(f.compose(PadOut { lx: 32767, ..none }, INSERT, &held(b"YO")).axes[0], 65535);
        assert_eq!(f.compose(PadOut { lx: -32768, ..none }, INSERT, &|_| false).axes[0], 0);
        // Through the shaping: 40% steer, full gas.
        let s = settings(&Settings::default());
        let input = to_input(&f.compose(none, INSERT, &held(b"UO")), &s);
        assert!((input.steer - 0.4).abs() < 1e-3 && input.gas > 0.999, "{input:?}");
    }

    #[test]
    fn resting_stick_is_centred_and_full_left_is_full_range() {
        assert_eq!(steer_axis(0), 32768);
        assert_eq!(steer_axis(2000), 32768);
        assert_eq!(steer_axis(-32768), 0);
        assert_eq!(steer_axis(32767), 65535);
    }

    #[test]
    fn dpad_to_hat() {
        assert_eq!(pov(0), None);
        assert_eq!(pov(XI_UP), Some(0));
        assert_eq!(pov(XI_UP | XI_RIGHT), Some(4500));
        assert_eq!(pov(XI_DOWN), Some(18000));
        assert_eq!(pov(XI_LEFT), Some(27000));
        assert_eq!(pov(XI_UP | XI_LEFT), Some(31500));
        assert_eq!(pov(XI_UP | XI_DOWN), None);
    }
}
