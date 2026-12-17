//! The clutch pedal as more than a switch (both off by default): a progressive bite point (`clutch_bite = 1`) and gear
//! grinding when the H-shifter goes into a gear without the clutch (`gear_grind = 1`). Pure.

use crate::settings::Settings;
use crate::types::GearCommand;

/// Under this engagement the drive is cut outright; over [`ENGAGED`] it is the game's own again.
pub const FREE: f32 = 0.02;
pub const ENGAGED: f32 = 0.98;
/// Under this engagement the clutch holds too little to stall the engine (and the key can be turned again).
pub const STALL_FREE: f32 = 0.35;

/// How far the clutch is engaged (0: free, 1: locked) with the pedal at `pedal` (0: up, 1: floored): locked until the
/// bite zone, free past it, smooth in between. The zone is `clutch_bite_width` % of the travel, centred on
/// `clutch_bite_point` %.
pub fn engagement(pedal: f32, s: &Settings) -> f32 {
    if !pedal.is_finite() {
        return 1.0;
    }
    let width = (s.clutch_bite_width as f32 / 100.0).max(0.01);
    let start = s.clutch_bite_point as f32 / 100.0 - width / 2.0;
    let x = ((pedal - start) / width).clamp(0.0, 1.0);
    1.0 - x * x * (3.0 - 2.0 * x)
}

/// What the clutch does to the drive this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drive {
    /// No torque to the wheels.
    pub cut: bool,
    /// Slipping: this share of the torque.
    pub partial: Option<f32>,
    /// Free as far as the engine stall is concerned.
    pub stall_free: bool,
}

/// The drive for the pedal at `pedal`. `bite`: the bite point applies (the option is on, a manual mode, the driver
/// drives); otherwise the switch at `clutch_threshold` (`threshold_in`), exactly as without this module.
pub fn drive(bite: bool, pedal: f32, threshold_in: bool, s: &Settings) -> Drive {
    if !bite {
        return Drive { cut: threshold_in, partial: None, stall_free: threshold_in };
    }
    let e = engagement(pedal, s);
    Drive { cut: e <= FREE, partial: (e > FREE && e < ENGAGED).then_some(e), stall_free: e < STALL_FREE }
}

/// A lever back in the gear it just left within this long (s) is a contact bouncing, not a gear change.
pub const BOUNCE_S: f32 = 0.12;

/// Gear grinding: a gear entered without the clutch is refused until the lever goes back to neutral.
#[derive(Debug, Default)]
pub struct Grind {
    /// The position let through last (0: neutral); None: not watching yet.
    accepted: Option<i32>,
    /// The gear left for neutral, and how long ago (s).
    left: Option<(i32, f32)>,
    /// The gear being refused.
    refused: Option<i32>,
}

/// What [`Grind::update`] says.
#[derive(Clone, Debug, PartialEq)]
pub struct GrindOut {
    pub command: GearCommand,
    /// The gears are grinding now (the wheel shakes).
    pub grinding: bool,
    pub line: Option<String>,
}

impl Grind {
    /// One tick. `active`: the option is on and the driver drives with the H-pattern; `clutch_in`: the pedal is past
    /// `clutch_threshold`.
    pub fn update(&mut self, active: bool, command: GearCommand, clutch_in: bool, dt_s: f32) -> GrindOut {
        let pass = GrindOut { command, grinding: false, line: None };
        let GearCommand::Hold(n) = command else {
            *self = Grind::default();
            return pass;
        };
        if !active {
            *self = Grind::default();
            return pass;
        }
        let dt = if dt_s.is_finite() { dt_s.clamp(0.0, 0.05) } else { 0.0 };
        let Some(accepted) = self.accepted else {
            // The lever as it is when the watching starts (getting in, the option turned on): no grind.
            self.accepted = Some(n);
            return pass;
        };
        if n == 0 {
            self.left = match self.left {
                _ if accepted != 0 => Some((accepted, 0.0)),
                Some((g, t)) => Some((g, t + dt)),
                None => None,
            };
            self.accepted = Some(0);
            self.refused = None;
            return pass;
        }
        if n == accepted {
            return pass;
        }
        if self.refused != Some(n) {
            let bounce = self.left.is_some_and(|(g, t)| g == n && t < BOUNCE_S);
            if clutch_in || bounce {
                self.accepted = Some(n);
                self.left = None;
                self.refused = None;
                return pass;
            }
            self.refused = Some(n);
            self.accepted = Some(0);
            self.left = None;
            let gear = if n < 0 { "R".to_owned() } else { n.to_string() };
            return GrindOut {
                command: GearCommand::Hold(0),
                grinding: true,
                line: Some(format!("clutch: gear {gear} without the clutch: grinding, neutral until the lever is out again")),
            };
        }
        GrindOut { command: GearCommand::Hold(0), grinding: !clutch_in, line: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GearCommand::{Automatic, Hold, Sequential};

    #[test]
    fn engagement_falls_smoothly_across_the_bite_zone() {
        let s = Settings::default();
        assert_eq!((s.clutch_bite_point, s.clutch_bite_width), (45, 25));
        assert_eq!(engagement(0.0, &s), 1.0);
        assert_eq!(engagement(0.3, &s), 1.0);
        assert!((engagement(0.45, &s) - 0.5).abs() < 1e-3);
        assert_eq!(engagement(0.6, &s), 0.0);
        assert_eq!(engagement(1.0, &s), 0.0);
        let mut last = 1.0;
        for i in 0..=100 {
            let e = engagement(i as f32 / 100.0, &s);
            assert!(e <= last);
            last = e;
        }
        assert_eq!(engagement(f32::NAN, &s), 1.0);
    }

    #[test]
    fn the_bite_point_is_configurable() {
        let s = Settings { clutch_bite_point: 70, clutch_bite_width: 10, ..Settings::default() };
        assert_eq!(engagement(0.6, &s), 1.0);
        assert!((engagement(0.7, &s) - 0.5).abs() < 1e-3);
        assert_eq!(engagement(0.8, &s), 0.0);
    }

    #[test]
    fn without_the_option_it_is_the_threshold_switch() {
        let s = Settings::default();
        for pedal in [0.0, 0.45, 0.59, 0.6, 1.0] {
            let held = pedal >= s.clutch_threshold;
            assert_eq!(drive(false, pedal, held, &s), Drive { cut: held, partial: None, stall_free: held });
        }
    }

    #[test]
    fn with_it_the_drive_slips_and_the_stall_is_freed_past_the_bite() {
        let s = Settings::default();
        assert_eq!(drive(true, 0.0, false, &s), Drive { cut: false, partial: None, stall_free: false });
        assert_eq!(drive(true, 1.0, true, &s), Drive { cut: true, partial: None, stall_free: true });
        let mid = drive(true, 0.45, false, &s);
        assert!(!mid.cut && mid.partial.is_some_and(|e| (e - 0.5).abs() < 1e-3) && !mid.stall_free);
        let deep = drive(true, 0.52, false, &s);
        assert!(deep.partial.is_some() && deep.stall_free);
    }

    #[test]
    fn the_stall_still_happens_letting_the_clutch_out_and_not_before() {
        let s = Settings::default();
        let mut stall = crate::stall::Stall::default();
        let mut run = |pedal: f32| {
            let d = drive(true, pedal, pedal >= s.clutch_threshold, &s);
            let mut stalled = false;
            for _ in 0..100 {
                let i = crate::stall::StallIn {
                    creeping: false,
                    gear: 1,
                    clutch_in: d.stall_free,
                    gas: 0.0,
                    brake: 0.0,
                    speed_kmh: Some(0.0),
                    dt_s: 0.01,
                };
                stalled |= stall.update(&i) == Some(crate::stall::StallEvent::Stalled);
            }
            stalled
        };
        assert!(!run(1.0), "floored");
        assert!(!run(0.55), "just biting");
        assert!(run(0.1), "let out without throttle");
    }

    fn g() -> Grind {
        let mut g = Grind::default();
        g.update(true, Hold(0), false, 0.01);
        g
    }

    #[test]
    fn a_gear_without_the_clutch_grinds_and_stays_out() {
        let mut g = g();
        let o = g.update(true, Hold(2), false, 0.01);
        assert_eq!((o.command, o.grinding, o.line.is_some()), (Hold(0), true, true));
        let o = g.update(true, Hold(2), false, 0.01);
        assert_eq!((o.command, o.grinding, o.line), (Hold(0), true, None));
        // The clutch afterwards stops the noise but does not put the gear in (unlike require_clutch).
        let o = g.update(true, Hold(2), true, 0.01);
        assert_eq!((o.command, o.grinding), (Hold(0), false));
        // Out, and in again with the clutch.
        g.update(true, Hold(0), true, 0.01);
        assert_eq!(g.update(true, Hold(2), true, 0.01).command, Hold(2));
        assert_eq!(g.update(true, Hold(2), false, 0.01).command, Hold(2), "kept once the clutch is out");
    }

    #[test]
    fn neutral_never_needs_the_clutch_and_reverse_does() {
        let mut g = g();
        g.update(true, Hold(1), true, 0.01);
        assert_eq!(g.update(true, Hold(0), false, 0.01), GrindOut { command: Hold(0), grinding: false, line: None });
        for _ in 0..30 {
            g.update(true, Hold(0), false, 0.01);
        }
        assert!(g.update(true, Hold(-1), false, 0.01).grinding);
    }

    #[test]
    fn a_bouncing_contact_does_not_grind_but_a_slow_return_does() {
        let mut g = g();
        g.update(true, Hold(3), true, 0.01);
        g.update(true, Hold(0), false, 0.01);
        assert_eq!(g.update(true, Hold(3), false, 0.01).command, Hold(3));
        for _ in 0..30 {
            g.update(true, Hold(0), false, 0.01);
        }
        assert!(g.update(true, Hold(3), false, 0.01).grinding);
    }

    #[test]
    fn straight_from_one_gear_to_another_grinds_too() {
        let mut g = g();
        g.update(true, Hold(2), true, 0.01);
        assert!(g.update(true, Hold(3), false, 0.01).grinding);
    }

    #[test]
    fn a_lever_already_in_gear_is_taken_as_it_is() {
        let mut g = Grind::default();
        assert_eq!(g.update(true, Hold(4), false, 0.01), GrindOut { command: Hold(4), grinding: false, line: None });
    }

    #[test]
    fn off_or_not_the_h_pattern_passes_everything() {
        let mut g = g();
        assert_eq!(g.update(false, Hold(2), false, 0.01).command, Hold(2));
        assert_eq!(g.update(true, Sequential(1), false, 0.01).command, Sequential(1));
        assert_eq!(g.update(true, Automatic, false, 0.01).command, Automatic);
    }
}
