//! Gearbox modes, H-pattern positions, paddles and clutch -> `GearCommand`.

use crate::settings::Settings;
use crate::types::{GearCommand, GearMode, ShifterOut, WheelInput};

/// Shifter state machine.
pub struct Shifter {
    mode: GearMode,
}

impl Shifter {
    pub fn new(mode: GearMode) -> Self {
        Shifter { mode }
    }

    pub fn update(&mut self, _input: &WheelInput, _s: &Settings) -> ShifterOut {
        // RED stub: wrong on purpose.
        ShifterOut {
            command: GearCommand::Automatic,
            clutch_disengaged: false,
            mode: self.mode,
            consumed: 0,
            mode_changed: false,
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
    fn clutch_threshold() {
        let s = settings();
        let mut sh = Shifter::new(GearMode::HPattern);
        assert!(!sh.update(&input(0, 0.59), &s).clutch_disengaged);
        assert!(sh.update(&input(0, 0.6), &s).clutch_disengaged);
        let mut a = Shifter::new(GearMode::Automatic);
        assert!(!a.update(&input(0, 1.0), &s).clutch_disengaged);
    }
}
