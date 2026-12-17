//! Built-in per-wheel pedal axes, picked by the opened wheel's USB ids. Pure.
//!
//! A profile is applied once: its axes are written to the ini with `wheel_profile = 0`, and from then on they are the
//! user's like any other value. It never touches an ini whose axes are not the generic defaults.

use crate::settings::Settings;

/// One wheel model's pedal axes, as ini values.
pub struct Profile {
    pub name: &'static str,
    pub vidpid: (u16, u16),
    pub gas: &'static str,
    pub brake: &'static str,
    pub clutch: &'static str,
}

/// Adding a wheel is one entry: only with axes (and inversions) known for that exact model.
pub const PROFILES: &[Profile] =
    &[Profile { name: "Logitech G920", vidpid: (0x046d, 0xc262), gas: "Y-", brake: "Rz-", clutch: "Slider0-" }];

/// Nothing about the axes has been chosen by the user: all four are the generic defaults, the pedals are the wheel's.
fn untouched(s: &Settings) -> bool {
    let d = Settings::default();
    s.pedals_device.trim().is_empty()
        && (s.axis_steer, s.axis_gas, s.axis_brake, s.axis_clutch) == (d.axis_steer, d.axis_gas, d.axis_brake, d.axis_clutch)
}

/// The profile to apply for the opened wheel `vidpid` with the user's settings `s`, if any.
pub fn pending(vidpid: (u16, u16), s: &Settings) -> Option<&'static Profile> {
    if !s.wheel_profile || s.fake_wheel {
        return None;
    }
    let p = PROFILES.iter().find(|p| p.vidpid == vidpid)?;
    untouched(s).then_some(p)
}

impl Profile {
    /// The ini lines that apply it.
    pub fn edits(&self) -> Vec<(&'static str, String)> {
        vec![
            ("gas", self.gas.to_owned()),
            ("brake", self.brake.to_owned()),
            ("clutch", self.clutch.to_owned()),
            ("wheel_profile", "0".to_owned()),
        ]
    }

    /// The same on settings in memory.
    pub fn apply(&self, s: &mut Settings) {
        for (k, v) in self.edits() {
            let _ = s.set(k, &v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ini_set, Axis, AxisMap};

    const G920: (u16, u16) = (0x046d, 0xc262);

    fn parse(text: &str) -> Settings {
        Settings::parse(text).0
    }

    #[test]
    fn the_g920_gets_the_owners_axes() {
        let mut s = Settings::default();
        pending(G920, &s).expect("a profile").apply(&mut s);
        let inv = |axis| AxisMap { axis, invert: true };
        assert_eq!((s.axis_gas, s.axis_brake, s.axis_clutch), (inv(Axis::Y), inv(Axis::Rz), inv(Axis::Slider0)));
        assert_eq!(s.axis_steer, Settings::default().axis_steer);
        assert!(!s.wheel_profile);
    }

    #[test]
    fn every_entry_is_valid_and_unique() {
        for (i, p) in PROFILES.iter().enumerate() {
            for (k, v) in p.edits() {
                Settings::default().set(k, &v).unwrap_or_else(|e| panic!("{}: {k} = {v}: {e}", p.name));
            }
            assert!(!PROFILES[..i].iter().any(|q| q.vidpid == p.vidpid), "{}", p.name);
        }
    }

    #[test]
    fn other_wheels_get_nothing() {
        let s = Settings::default();
        for id in [(0x11ff, 0x1211), (0x046d, 0xc24f), (0x046d, 0xc26e), (0, 0)] {
            assert!(pending(id, &s).is_none(), "{id:?}");
        }
    }

    #[test]
    fn an_ini_from_before_the_key_counts_as_on() {
        assert!(pending(G920, &parse("gas = Y\nbrake = Rz\nclutch = Slider0")).is_some());
        assert!(pending(G920, &parse("spring = 80")).is_some());
    }

    #[test]
    fn any_axis_the_user_set_wins() {
        for text in ["steer = X-", "gas = Z", "gas = Y-", "brake = Rz-", "brake = None", "clutch = Slider1", "pedals_device = Sprint"] {
            assert!(pending(G920, &parse(text)).is_none(), "{text}");
        }
    }

    #[test]
    fn opt_out_and_fake_wheel() {
        assert!(pending(G920, &parse("wheel_profile = 0")).is_none());
        assert!(pending(G920, &parse("fake_wheel = 1")).is_none());
    }

    #[test]
    fn once_written_a_later_binding_of_the_generic_axes_is_kept() {
        let mut text = Settings::DEFAULT_INI.as_bytes().to_vec();
        for (k, v) in PROFILES[0].edits() {
            text = ini_set(&text, k, &v);
        }
        for (k, v) in [("gas", "Y"), ("brake", "Rz"), ("clutch", "Slider0")] {
            text = ini_set(&text, k, v);
        }
        assert!(pending(G920, &parse(std::str::from_utf8(&text).unwrap())).is_none());
    }
}
