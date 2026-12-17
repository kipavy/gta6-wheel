//! Gearbox modes, H-pattern positions, paddles and clutch -> `GearCommand`.

use crate::settings::Settings;
use crate::types::{GearCommand, GearMode, ShifterOut, WheelInput};

/// Mask of button `n` (1-based); 0 when unassigned or out of range.
fn mask(n: u8) -> u128 {
    n.checked_sub(1)
        .and_then(|b| 1u128.checked_shl(u32::from(b)))
        .unwrap_or(0)
}

/// Shifter state machine.
pub struct Shifter {
    mode: GearMode,
    prev_buttons: u128,
    /// Lever position: -1 reverse, 0 neutral, 1..=6.
    pos: i32,
    /// Gear currently engaged for H-pattern output.
    engaged: i32,
    /// Waiting for the clutch to engage `pos`.
    pending: bool,
}

impl Shifter {
    pub fn new(mode: GearMode) -> Self {
        Shifter { mode, prev_buttons: 0, pos: 0, engaged: 0, pending: false }
    }

    pub fn update(&mut self, input: &WheelInput, s: &Settings) -> ShifterOut {
        self.update_with(input, None, s)
    }

    /// As [`Shifter::update`]; `lever`: the buttons the H positions are read from when the shifter is a device of its
    /// own (`None`: the wheel's buttons).
    pub fn update_with(&mut self, input: &WheelInput, lever: Option<u128>, s: &Settings) -> ShifterOut {
        let b = input.buttons;
        let pressed = |n: u8| {
            let m = mask(n);
            m != 0 && lever.unwrap_or(b) & m != 0
        };
        let rose = |n: u8| {
            let m = mask(n);
            m != 0 && b & m != 0 && self.prev_buttons & m == 0
        };

        // Mode combo: rising edge of "all combo buttons down".
        let combo: Vec<u128> = s.mode_combo.iter().map(|&n| mask(n)).filter(|&m| m != 0).collect();
        let all_down = |buttons: u128| !combo.is_empty() && combo.iter().all(|&m| buttons & m != 0);
        let mut mode_changed = false;
        if all_down(b) && !all_down(self.prev_buttons) {
            self.mode = match self.mode {
                GearMode::HPattern => GearMode::Sequential,
                GearMode::Sequential => GearMode::Automatic,
                GearMode::Automatic => GearMode::HPattern,
            };
            mode_changed = true;
        }

        let clutch_in = input.clutch >= s.clutch_threshold;

        // Lever tracking (every tick, so entering H-pattern is coherent).
        let new_pos = s
            .shifter
            .iter()
            .position(|&n| pressed(n))
            .map(|i| if i == 0 { -1 } else { i as i32 })
            .unwrap_or(0);
        if new_pos != self.pos {
            self.pos = new_pos;
            if new_pos == 0 {
                self.engaged = 0;
                self.pending = false;
            } else if !s.require_clutch || clutch_in {
                self.engaged = new_pos;
                self.pending = false;
            } else {
                self.engaged = 0;
                self.pending = true;
            }
        } else if self.pending && self.pos != 0 && clutch_in {
            self.engaged = self.pos;
            self.pending = false;
        }

        // Paddles.
        let mut step = 0;
        if rose(s.paddle_up) {
            step += 1;
        }
        if rose(s.paddle_down) {
            step -= 1;
        }
        if step != 0 && self.mode == GearMode::Automatic {
            self.mode = GearMode::Sequential;
            mode_changed = true;
        }

        let command = match self.mode {
            GearMode::Automatic => GearCommand::Automatic,
            GearMode::Sequential => GearCommand::Sequential(step),
            GearMode::HPattern => GearCommand::Hold(self.engaged),
        };

        // A separate shifter's numbers are not wheel buttons: nothing of them is taken from the wheel.
        let on_wheel: &[u8] = if lever.is_some() { &[] } else { &s.shifter };
        let consumed = on_wheel
            .iter()
            .copied()
            .chain([s.paddle_up, s.paddle_down])
            .chain(s.mode_combo.iter().copied())
            .fold(0u128, |acc, n| acc | mask(n));

        self.prev_buttons = b;
        ShifterOut {
            command,
            clutch_disengaged: self.mode != GearMode::Automatic && clutch_in,
            mode: self.mode,
            consumed,
            mode_changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(n: u8) -> u128 {
        1u128 << (n - 1)
    }

    fn input(buttons: u128, clutch: f32) -> WheelInput {
        WheelInput { steer: 0.0, gas: 0.0, brake: 0.0, clutch, buttons, pov: None }
    }

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.shifter = [13, 8, 9, 10, 11, 12, 14];
        s.paddle_up = 5;
        s.paddle_down = 6;
        s.mode_combo = vec![1, 2];
        s.require_clutch = false;
        s.clutch_threshold = 0.6;
        s
    }

    #[test]
    fn h_position_holds_gear_and_neutral_when_released() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::HPattern);
        assert_eq!(sh.update(&input(bit(9), 0.0), &s).command, GearCommand::Hold(2));
        assert_eq!(sh.update(&input(0, 0.0), &s).command, GearCommand::Hold(0));
        assert_eq!(sh.update(&input(bit(13), 0.0), &s).command, GearCommand::Hold(-1));
        // two positions at once: lowest index wins (reverse first)
        assert_eq!(sh.update(&input(bit(13) | bit(9), 0.0), &s).command, GearCommand::Hold(-1));
        assert_eq!(sh.update(&input(bit(9) | bit(14), 0.0), &s).command, GearCommand::Hold(2));
    }

    #[test]
    fn require_clutch_blocks_clutchless_shift() {
        let mut s = settings();
        s.require_clutch = true;
        let mut sh = Shifter::new(GearMode::HPattern);
        assert_eq!(sh.update(&input(bit(8), 0.0), &s).command, GearCommand::Hold(0));
        assert_eq!(sh.update(&input(bit(9), 0.0), &s).command, GearCommand::Hold(0));
        assert_eq!(sh.update(&input(bit(9), 0.8), &s).command, GearCommand::Hold(2));
        // gear persists after the clutch is released
        assert_eq!(sh.update(&input(bit(9), 0.0), &s).command, GearCommand::Hold(2));
        // neutral never needs the clutch
        assert_eq!(sh.update(&input(0, 0.0), &s).command, GearCommand::Hold(0));
    }

    #[test]
    fn paddle_steps_once_per_press() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::Sequential);
        assert_eq!(sh.update(&input(bit(5), 0.0), &s).command, GearCommand::Sequential(1));
        assert_eq!(sh.update(&input(bit(5), 0.0), &s).command, GearCommand::Sequential(0));
        assert_eq!(sh.update(&input(bit(5), 0.0), &s).command, GearCommand::Sequential(0));
        assert_eq!(sh.update(&input(bit(6), 0.0), &s).command, GearCommand::Sequential(-1));
    }

    #[test]
    fn paddle_in_automatic_goes_sequential() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::Automatic);
        let out = sh.update(&input(bit(5), 0.0), &s);
        assert_eq!(out.mode, GearMode::Sequential);
        assert_eq!(out.command, GearCommand::Sequential(1));
        assert!(out.mode_changed);
    }

    #[test]
    fn combo_cycles_modes() {
        let s = settings();
        let combo = bit(1) | bit(2);
        let mut sh = Shifter::new(GearMode::HPattern);
        let o = sh.update(&input(combo, 0.0), &s);
        assert_eq!(o.mode, GearMode::Sequential);
        assert!(o.mode_changed);
        let o = sh.update(&input(combo, 0.0), &s);
        assert_eq!(o.mode, GearMode::Sequential);
        assert!(!o.mode_changed);
        // releasing one button re-arms
        sh.update(&input(bit(1), 0.0), &s);
        assert_eq!(sh.update(&input(combo, 0.0), &s).mode, GearMode::Automatic);
        sh.update(&input(0, 0.0), &s);
        assert_eq!(sh.update(&input(combo, 0.0), &s).mode, GearMode::HPattern);
    }

    #[test]
    fn a_separate_shifter_gives_the_gear_and_takes_no_wheel_button() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::HPattern);
        let out = sh.update_with(&input(bit(13), 0.0), Some(bit(9)), &s);
        assert_eq!(out.command, GearCommand::Hold(2), "the lever's 9, not the wheel's 13");
        assert_eq!(out.consumed, bit(5) | bit(6) | bit(1) | bit(2));
        assert_eq!(sh.update_with(&input(bit(9), 0.0), Some(0), &s).command, GearCommand::Hold(0));
    }

    #[test]
    fn clutch_threshold() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::HPattern);
        assert!(!sh.update(&input(0, 0.59), &s).clutch_disengaged);
        assert!(sh.update(&input(0, 0.6), &s).clutch_disengaged);
        let mut a = Shifter::new(GearMode::Automatic);
        assert!(!a.update(&input(0, 1.0), &s).clutch_disengaged);
    }
}
