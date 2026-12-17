//! Driving-feel presets (`feel_preset`): each one scales the user's own settings while it is selected. Nothing is
//! written back: `off` gives the settings as they are in the ini.
//! The idea and the list of characters come from Wheel Bridge's driving-feel presets (maruyamajin, GPL-3.0); the
//! factors here are this mod's own.

use crate::settings::{Settings, PCT_MAX, ROAD_FEEL, STEER_RATIO};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeelPreset {
    Off,
    Sport,
    Drift,
    City,
    Muscle,
    Supercar,
    Rally,
    Suv,
}

pub const ALL: [FeelPreset; 8] = [
    FeelPreset::Off,
    FeelPreset::Sport,
    FeelPreset::Drift,
    FeelPreset::City,
    FeelPreset::Muscle,
    FeelPreset::Supercar,
    FeelPreset::Rally,
    FeelPreset::Suv,
];

/// Factors on the user's values, in percent.
struct Scale {
    spring: u32,
    spring_speed: u32,
    damper: u32,
    tyre: u32,
    road: u32,
    vibration: u32,
    ratio: u32,
}

impl FeelPreset {
    pub fn key(self) -> &'static str {
        match self {
            FeelPreset::Off => "off",
            FeelPreset::Sport => "sport",
            FeelPreset::Drift => "drift",
            FeelPreset::City => "city",
            FeelPreset::Muscle => "muscle",
            FeelPreset::Supercar => "supercar",
            FeelPreset::Rally => "rally",
            FeelPreset::Suv => "suv",
        }
    }

    /// The name in the menu (French, English).
    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            FeelPreset::Off => ("Aucun", "Off"),
            FeelPreset::Sport => ("Sport", "Sport"),
            FeelPreset::Drift => ("Drift", "Drift"),
            FeelPreset::City => ("Citadine", "City"),
            FeelPreset::Muscle => ("Muscle car", "Muscle"),
            FeelPreset::Supercar => ("Supercar", "Supercar"),
            FeelPreset::Rally => ("Rallye", "Rally"),
            FeelPreset::Suv => ("SUV", "SUV"),
        }
    }

    pub fn parse(v: &str) -> Result<FeelPreset, String> {
        ALL.into_iter()
            .find(|p| p.key().eq_ignore_ascii_case(v))
            .ok_or_else(|| "expected off, sport, drift, city, muscle, supercar, rally or suv".to_owned())
    }

    fn scale(self) -> Option<Scale> {
        let s = |spring, spring_speed, damper, tyre, road, vibration, ratio| {
            Some(Scale { spring, spring_speed, damper, tyre, road, vibration, ratio })
        };
        match self {
            FeelPreset::Off => None,
            FeelPreset::Sport => s(110, 120, 110, 120, 115, 110, 90),
            FeelPreset::Drift => s(70, 75, 70, 140, 110, 115, 80),
            FeelPreset::City => s(75, 80, 90, 85, 80, 70, 100),
            FeelPreset::Muscle => s(125, 110, 135, 100, 110, 135, 110),
            FeelPreset::Supercar => s(105, 135, 115, 135, 125, 115, 85),
            FeelPreset::Rally => s(90, 95, 85, 125, 160, 130, 80),
            FeelPreset::Suv => s(120, 90, 150, 75, 70, 85, 120),
        }
    }
}

/// Applies `s.feel_preset` to the values in `s` (the runtime's copy of the settings, never the one written to the
/// ini). A value at 0 (off) stays at 0; every result stays in its setting's range.
pub fn apply(s: &mut Settings) {
    let Some(k) = s.feel_preset.scale() else { return };
    let pct = |v: u32, f: u32| ((v * f + 50) / 100).min(PCT_MAX);
    s.spring = pct(s.spring, k.spring);
    s.spring_speed = pct(s.spring_speed, k.spring_speed);
    s.damper = pct(s.damper, k.damper);
    s.tyre_feel = pct(s.tyre_feel, k.tyre);
    s.road_feel = (s.road_feel * k.road as f32 / 100.0).clamp(ROAD_FEEL.0, ROAD_FEEL.1);
    s.surface_feel = pct(s.surface_feel, k.road);
    s.rumble = pct(s.rumble, k.vibration);
    s.engine_feel = pct(s.engine_feel, k.vibration);
    s.steer_ratio = (s.steer_ratio * k.ratio as f32 / 100.0).clamp(STEER_RATIO.0, STEER_RATIO.1);
    s.steer_ratio_heavy = (s.steer_ratio_heavy * k.ratio as f32 / 100.0).clamp(1.0, STEER_RATIO.1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(p: FeelPreset) -> Settings {
        let mut s = Settings { feel_preset: p, ..Settings::default() };
        apply(&mut s);
        s
    }

    #[test]
    fn off_changes_nothing() {
        assert_eq!(with(FeelPreset::Off), Settings::default());
    }

    #[test]
    fn a_preset_scales_the_users_values() {
        let mut s = Settings { feel_preset: FeelPreset::Drift, spring: 50, damper: 20, steer_ratio: 15.0, ..Settings::default() };
        apply(&mut s);
        assert_eq!((s.spring, s.damper, s.steer_ratio), (35, 14, 12.0));
    }

    #[test]
    fn zero_stays_zero_and_ranges_hold() {
        for p in ALL {
            let mut s = Settings { feel_preset: p, spring: 0, engine_feel: 0, road_feel: 0.0, steer_ratio: 0.0, tyre_feel: 100, ..Settings::default() };
            apply(&mut s);
            assert_eq!((s.spring, s.engine_feel, s.road_feel, s.steer_ratio), (0, 0, 0.0, 0.0), "{p:?}");
            assert!(s.tyre_feel <= 100);
        }
    }

    #[test]
    fn every_name_parses_back() {
        for p in ALL {
            assert_eq!(FeelPreset::parse(p.key()), Ok(p));
        }
        assert!(FeelPreset::parse("boat").is_err());
    }
}
