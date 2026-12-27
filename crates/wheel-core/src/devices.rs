//! Controls on separate USB devices: pedals, an H-shifter, a handbrake and a turn-signal stalk may each be read from
//! their own DirectInput device (`pedals_device`, `shifter_device`, `handbrake_device`, `indicator_device`; empty =
//! the wheel). Pure: which device a name means, and how the reads combine. The devices themselves are opened by `dinput::Aux`.

use crate::dinput::{pick, Dev};
use crate::settings::{AxisMap, Settings};
use crate::shaping::{axis_index, pedal, throttle, to_input};
use crate::types::{RawWheel, WheelInput};

/// The reads for the roles this tick. A role whose device setting is empty is the wheel's read; a role whose device
/// is not connected (or not read) is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub pedals: Option<RawWheel>,
    pub shifter: Option<RawWheel>,
    pub handbrake: Option<RawWheel>,
    pub indicator: Option<RawWheel>,
}

/// The device a role's setting means: as [`pick`], but a name that matches the wheel and another device means the
/// other one ("moza" with a base and pedals of that make); the wheel itself only when nothing else matches. An empty
/// setting names no device.
pub fn pick_aux(devs: &[Dev], wanted: &str, wheel: Option<usize>) -> Option<usize> {
    if wanted.trim().is_empty() {
        return None;
    }
    let others: Vec<usize> = (0..devs.len()).filter(|&i| Some(i) != wheel).collect();
    let list: Vec<Dev> = others.iter().filter_map(|&i| devs.get(i).cloned()).collect();
    match pick(&list, wanted) {
        Some(j) => others.get(j).copied(),
        None => pick(devs, wanted),
    }
}

/// Marks in `moved` the axes of `raw` that have reported: DirectInput gives the middle of the range for an axis the
/// device has said nothing about yet.
pub fn note_moved(raw: &RawWheel, moved: &mut [bool; 8]) {
    for (m, v) in moved.iter_mut().zip(raw.axes) {
        *m |= !(32767..=32768).contains(&v);
    }
}

/// `raw` with the axes of `maps` (the pedals, the handbrake) that have not reported yet released, not half pressed.
pub fn rest_unmoved(mut raw: RawWheel, moved: &[bool; 8], maps: &[AxisMap]) -> RawWheel {
    for m in maps {
        let Some(i) = axis_index(m.axis) else { continue };
        if let (Some(v), Some(false)) = (raw.axes.get_mut(i), moved.get(i)) {
            *v = if m.invert { 65535 } else { 0 };
        }
    }
    raw
}

/// The driver's input: steering, buttons and hat from the wheel, the three pedals from `pedals_device` when it is
/// set (all released while that device is not read, whatever the axes' inversion).
pub fn input(wheel: &RawWheel, extra: &Extra, s: &Settings) -> WheelInput {
    let mut i = to_input(wheel, s);
    if !s.pedals_device.trim().is_empty() {
        let p = |m| extra.pedals.as_ref().map_or(0.0, |r| pedal(r, m, s.pedal_deadzone));
        let gas = extra.pedals.as_ref().map_or(0.0, |r| throttle(r, s));
        (i.gas, i.brake, i.clutch) = (gas, p(s.axis_brake), p(s.axis_clutch));
    }
    i
}

/// The buttons the H-shifter's positions are read from: `None` with no `shifter_device` (the wheel's buttons), else
/// that device's (none held while it is not read: neutral).
pub fn lever_buttons(extra: &Extra, s: &Settings) -> Option<u128> {
    (!s.shifter_device.trim().is_empty()).then(|| extra.shifter.map_or(0, |r| r.buttons))
}

/// How far under `handbrake_threshold` the lever must come back to let go (no flicker at the threshold).
pub const HANDBRAKE_HYSTERESIS: f32 = 0.05;

/// Whether the player's handbrake is pulled (`was`: last tick's answer): the `handbrake` axis at or past
/// `handbrake_threshold`, or `handbrake_button` held. Read from `handbrake_device`, or the wheel when that is empty.
pub fn handbrake(wheel: &RawWheel, extra: &Extra, s: &Settings, was: bool) -> bool {
    let raw = if s.handbrake_device.trim().is_empty() { Some(wheel) } else { extra.handbrake.as_ref() };
    let Some(raw) = raw else { return false };
    let button = s
        .handbrake_button
        .checked_sub(1)
        .and_then(|b| 1u128.checked_shl(u32::from(b)))
        .is_some_and(|m| raw.buttons & m != 0);
    let at = if was { s.handbrake_threshold - HANDBRAKE_HYSTERESIS } else { s.handbrake_threshold };
    let v = pedal(raw, s.axis_handbrake, s.pedal_deadzone);
    button || (v > 0.0 && v >= at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, ffb: bool, vidpid: (u16, u16)) -> Dev {
        Dev { name: name.into(), ffb, vidpid }
    }

    fn raw(axes: [i32; 8], buttons: u128) -> RawWheel {
        RawWheel { axes, buttons, pov: None }
    }

    fn ini(text: &str) -> Settings {
        let (s, w) = Settings::parse(text);
        assert!(w.is_empty(), "{w:?}");
        s
    }

    #[test]
    fn a_role_prefers_a_device_that_is_not_the_wheel() {
        let devs = [
            dev("MOZA R5 Base", true, (0x346e, 0x0004)),
            dev("MOZA SR-P Pedals", false, (0x346e, 0x0001)),
            dev("Heusinkveld Handbrake", false, (0x30b7, 0x1002)),
        ];
        assert_eq!(pick_aux(&devs, "moza", Some(0)), Some(1));
        assert_eq!(pick_aux(&devs, "r5 base", Some(0)), Some(0), "only the wheel matches: the wheel");
        assert_eq!(pick_aux(&devs, "VID_30B7&PID_1002", Some(0)), Some(2));
        assert_eq!(pick_aux(&devs, "nomatch", Some(0)), None);
        assert_eq!(pick_aux(&devs, "", Some(0)), None, "empty is never a device (not the default pick)");
        assert_eq!(pick_aux(&devs, "handbrake", None), Some(2));
    }

    #[test]
    fn without_device_settings_the_input_is_the_wheels_exactly() {
        let s = Settings::default();
        let w = raw([40000, 50000, 3, 4, 5, 20000, 60000, 8], 0b1011);
        let extra = Extra { pedals: Some(raw([0; 8], 7)), shifter: Some(raw([0; 8], 9)), handbrake: Some(raw([65535; 8], 1)), indicator: None };
        assert_eq!(input(&w, &extra, &s), to_input(&w, &s));
        assert_eq!(input(&w, &Extra::default(), &s), to_input(&w, &s));
        assert_eq!(lever_buttons(&extra, &s), None);
        assert!(!handbrake(&w, &extra, &s, false), "no handbrake is mapped by default");
    }

    #[test]
    fn pedals_come_from_their_device_and_are_released_without_it() {
        let s = ini("pedals_device = pedals\ngas = X\nbrake = Y-\nclutch = Z\npedal_deadzone = 0\nfull_throttle = 100");
        let w = raw([65535, 0, 65535, 0, 0, 0, 0, 0], 0);
        let p = raw([13107, 0, 0, 0, 0, 0, 0, 0], 0);
        let i = input(&w, &Extra { pedals: Some(p), ..Extra::default() }, &s);
        assert!((i.gas - 0.2).abs() < 1e-3, "{i:?}");
        assert_eq!((i.brake, i.clutch), (1.0, 0.0));
        assert_eq!(i.steer, to_input(&w, &s).steer, "the steering stays the wheel's");
        let gone = input(&w, &Extra::default(), &s);
        assert_eq!((gone.gas, gone.brake, gone.clutch), (0.0, 0.0, 0.0), "an inverted brake is not full while unplugged");
    }

    #[test]
    fn a_pedal_that_has_not_reported_yet_is_released() {
        let s = ini("pedals_device = pedals\ngas = X\nbrake = Y-\nclutch = Z");
        let mut moved = [false; 8];
        let get = |r: RawWheel, moved: &mut [bool; 8]| {
            note_moved(&r, moved);
            let e = Extra { pedals: Some(rest_unmoved(r, moved, &[s.axis_gas, s.axis_brake, s.axis_clutch])), ..Extra::default() };
            let i = input(&raw([0; 8], 0), &e, &s);
            (i.gas, i.brake, i.clutch)
        };
        assert_eq!(get(raw([32768, 32767, 32768, 0, 0, 0, 0, 0], 0), &mut moved), (0.0, 0.0, 0.0), "as first read");
        assert_eq!(get(raw([65535, 32767, 32768, 0, 0, 0, 0, 0], 0), &mut moved), (1.0, 0.0, 0.0), "one pressed");
        let (gas, brake, _) = get(raw([32768, 32767, 32768, 0, 0, 0, 0, 0], 0), &mut moved);
        assert!(gas > 0.4 && brake == 0.0, "half way is half way once it has moved");
    }

    #[test]
    fn a_handbrake_that_has_not_reported_yet_is_released() {
        for (map, pulled) in [("X", 65535), ("X-", 0)] {
            let s = ini(&format!("handbrake_device = hb\nhandbrake = {map}\nhandbrake_threshold = 0.3"));
            let mut moved = [false; 8];
            let mut get = |x: i32| {
                let r = raw([x, 0, 0, 0, 0, 0, 0, 0], 0);
                note_moved(&r, &mut moved);
                let e = Extra { handbrake: Some(rest_unmoved(r, &moved, &[s.axis_handbrake])), ..Extra::default() };
                handbrake(&raw([0; 8], 0), &e, &s, false)
            };
            assert!(!get(32767), "{map}: as first read");
            assert!(get(pulled), "{map}: pulled");
            assert!(get(32767), "{map}: half way is half way once it has moved");
            assert!(!get(65535 - pulled), "{map}: let go");
        }
    }

    #[test]
    fn the_lever_is_read_from_its_device() {
        let s = ini("shifter_device = TH8A");
        let e = Extra { shifter: Some(raw([0; 8], 0b100)), ..Extra::default() };
        assert_eq!(lever_buttons(&e, &s), Some(0b100));
        assert_eq!(lever_buttons(&Extra::default(), &s), Some(0), "unplugged: neutral");
    }

    #[test]
    fn the_handbrake_axis_has_a_threshold_with_hysteresis() {
        let s = ini("handbrake = Z\nhandbrake_threshold = 0.5\npedal_deadzone = 0");
        let at = |v: f32| raw([0, 0, (v * 65535.0) as i32, 0, 0, 0, 0, 0], 0);
        let e = Extra::default();
        assert!(!handbrake(&at(0.3), &e, &s, false));
        assert!(handbrake(&at(0.51), &e, &s, false));
        assert!(!handbrake(&at(0.47), &e, &s, false));
        assert!(handbrake(&at(0.47), &e, &s, true), "held a little under the threshold");
        assert!(!handbrake(&at(0.44), &e, &s, true));
    }

    #[test]
    fn the_handbrake_reads_its_own_device_and_its_button() {
        let s = ini("handbrake_device = hb\nhandbrake = X-\nhandbrake_button = 3");
        let wheel = raw([0; 8], 0b100);
        let rest = raw([65535; 8], 0);
        let with = |r| Extra { handbrake: Some(r), ..Extra::default() };
        assert!(!handbrake(&wheel, &with(rest), &s, false), "the wheel's button 3 is not it");
        assert!(handbrake(&wheel, &with(raw([65535; 8], 0b100)), &s, false), "its button");
        assert!(handbrake(&wheel, &with(raw([0; 8], 0)), &s, false), "its axis, inverted");
        assert!(!handbrake(&wheel, &Extra::default(), &s, true), "unplugged: released");
    }
}
