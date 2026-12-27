//! The turn-signal stalk (`indicator_device`, `indicator_left`, `indicator_right`, `indicator_neutral`). The game has its
//! signals on the pad's D-pad left and right, each press turning one on or off. A stalk that springs back is a button
//! like any other; one that stays in place holds its button for as long as it is tilted, so its position is turned
//! into taps: one when it is moved to a side, one more when it comes back to the centre. Pure.

use crate::devices::Extra;
use crate::settings::{Settings, INDICATOR_RELEASE};
use crate::shaping::{DPAD_LEFT, DPAD_RIGHT};
use crate::types::RawWheel;

/// How long a tap holds the D-pad, and how long it is let go before the next one.
pub const TAP_MS: u64 = 100;
pub const GAP_MS: u64 = 100;

fn bit(n: u8) -> u128 {
    n.checked_sub(1).and_then(|b| 1u128.checked_shl(u32::from(b))).unwrap_or(0)
}

fn on_wheel(s: &Settings) -> bool {
    s.indicator_device.trim().is_empty()
}

/// The stalk's left and right buttons (masks). On the wheel, with a centre set, a side without a button of its own is
/// the one `buttons` has for it: that is where a wheel button is assigned.
pub fn sides(s: &Settings) -> (u128, u128) {
    let side = |own: u8, pad: u16| {
        if own == 0 && on_wheel(s) && s.indicator_neutral != 0 {
            s.buttons.iter().filter(|b| b.1 == pad).fold(0, |m, b| m | bit(b.0))
        } else {
            bit(own)
        }
    };
    (side(s.indicator_left, DPAD_LEFT), side(s.indicator_right, DPAD_RIGHT))
}

/// The wheel's buttons that are the stalk's: they are not also sent through `buttons`.
pub fn owned(s: &Settings) -> u128 {
    if !on_wheel(s) {
        return 0;
    }
    let (left, right) = sides(s);
    left | right | if s.indicator_neutral == INDICATOR_RELEASE { 0 } else { bit(s.indicator_neutral) }
}

/// The buttons of the device the stalk is on; `None` while it is not read.
pub fn buttons(wheel: Option<&RawWheel>, extra: &Extra, s: &Settings) -> Option<u128> {
    let raw = if on_wheel(s) { wheel.copied() } else { extra.indicator };
    raw.map(|r| r.buttons)
}

/// The stalk's position turned into presses of the D-pad.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stalk {
    /// The side the stalk is on (a D-pad bit, 0 = centre); `None` until first read.
    at: Option<u16>,
    /// It moved since first read: a stalk already tilted when you get in signals nothing until it is moved.
    moved: bool,
    /// The signal the taps have turned on (0 = none).
    on: u16,
    /// The last tap and when it began.
    tap: Option<(u16, u64)>,
}

impl Stalk {
    /// One tick: the D-pad bits to press. `held`: [`buttons`].
    pub fn tick(&mut self, held: Option<u128>, s: &Settings, now_ms: u64) -> u16 {
        let (left, right) = sides(s);
        if left | right == 0 {
            *self = Stalk::default();
            return 0;
        }
        let side = held.map(|b| match (b & left != 0, b & right != 0) {
            (true, false) => DPAD_LEFT,
            (false, true) => DPAD_RIGHT,
            _ => 0,
        });
        if s.indicator_neutral == 0 {
            *self = Stalk::default();
            return side.unwrap_or(0);
        }
        // Between two positions no button may be held: only the centre's own button is the centre, if it has one.
        let centred = s.indicator_neutral == INDICATOR_RELEASE || held.is_some_and(|b| b & bit(s.indicator_neutral) != 0);
        if let Some(now) = side.filter(|&x| x != 0 || centred) {
            self.moved |= self.at.is_some_and(|was| was != now);
            self.at = Some(now);
        }
        if let Some((pad, since)) = self.tap {
            let t = now_ms.saturating_sub(since);
            if t < TAP_MS {
                return pad;
            }
            if t < TAP_MS + GAP_MS {
                return 0;
            }
            self.tap = None;
        }
        let want = self.at.filter(|_| self.moved).unwrap_or(0);
        if want == self.on {
            return 0;
        }
        // The other side's signal goes off first.
        let pad = if self.on != 0 { std::mem::replace(&mut self.on, 0) } else { std::mem::replace(&mut self.on, want) | want };
        self.tap = Some((pad, now_ms));
        pad
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: u128 = 1 << 2;
    const R: u128 = 1 << 3;
    const N: u128 = 1 << 4;

    fn ini(text: &str) -> Settings {
        let (s, w) = Settings::parse(text);
        assert!(w.is_empty(), "{w:?}");
        s
    }

    /// Holds `b` for a second from `from`; the presses seen, in order.
    fn hold(st: &mut Stalk, s: &Settings, b: u128, from: u64) -> Vec<u16> {
        let mut out = Vec::new();
        let mut prev = 0;
        for t in (from..from + 1000).step_by(4) {
            let pad = st.tick(Some(b), s, t);
            if pad != 0 && pad != prev {
                out.push(pad);
            }
            prev = pad;
        }
        assert_eq!(prev, 0, "a tap, not held");
        out
    }

    #[test]
    fn nothing_is_set_by_default() {
        let s = Settings::default();
        assert_eq!((sides(&s), owned(&s)), ((0, 0), 0));
        assert_eq!(Stalk::default().tick(Some(u128::MAX), &s, 0), 0);
    }

    #[test]
    fn a_stalk_that_stays_in_place_taps_on_and_off() {
        for (centre, n) in [("5", N), ("release", 0)] {
            let s = ini(&format!("indicator_device = stalk\nindicator_left = 3\nindicator_right = 4\nindicator_neutral = {centre}"));
            let st = &mut Stalk::default();
            assert_eq!(hold(st, &s, n, 0), []);
            assert_eq!(hold(st, &s, L, 1000), [DPAD_LEFT], "on");
            assert_eq!(hold(st, &s, n, 2000), [DPAD_LEFT], "off");
            assert_eq!(hold(st, &s, R, 3000), [DPAD_RIGHT]);
            assert_eq!(hold(st, &s, L, 4000), [DPAD_RIGHT, DPAD_LEFT], "straight to the other side");
            assert_eq!(hold(st, &s, n, 5000), [DPAD_LEFT]);
        }
    }

    #[test]
    fn between_positions_the_stalk_has_not_moved() {
        let s = ini("indicator_device = stalk\nindicator_left = 3\nindicator_right = 4\nindicator_neutral = 5");
        let st = &mut Stalk::default();
        hold(st, &s, N, 0);
        assert_eq!(hold(st, &s, 0, 1000), []);
        hold(st, &s, L, 2000);
        assert_eq!(hold(st, &s, 0, 3000), [], "left its side, not at the centre yet");
        assert_eq!(st.tick(None, &s, 4000), 0, "unplugged: nothing");
        assert_eq!(hold(st, &s, N, 5000), [DPAD_LEFT]);
    }

    #[test]
    fn a_stalk_already_tilted_waits_to_be_moved() {
        let s = ini("indicator_device = stalk\nindicator_left = 3\nindicator_right = 4\nindicator_neutral = release");
        let st = &mut Stalk::default();
        assert_eq!(hold(st, &s, L, 0), []);
        assert_eq!(hold(st, &s, 0, 1000), [], "no signal of ours to turn off");
        assert_eq!(hold(st, &s, L, 2000), [DPAD_LEFT]);
    }

    #[test]
    fn a_quick_flick_ends_where_the_stalk_is() {
        let s = ini("indicator_device = stalk\nindicator_left = 3\nindicator_right = 4\nindicator_neutral = 5");
        let st = &mut Stalk::default();
        st.tick(Some(N), &s, 0);
        assert_eq!(st.tick(Some(L), &s, 10), DPAD_LEFT);
        assert_eq!(st.tick(Some(N), &s, 20), DPAD_LEFT, "the tap is finished first");
        assert_eq!(hold(st, &s, N, 24), [DPAD_LEFT, DPAD_LEFT], "the rest of it, then off");
        assert_eq!(st.on, 0);
    }

    #[test]
    fn without_a_centre_the_buttons_go_through() {
        let s = ini("indicator_device = stalk\nindicator_left = 3\nindicator_right = 4");
        let st = &mut Stalk::default();
        for t in [0, 500, 5000] {
            assert_eq!(st.tick(Some(L), &s, t), DPAD_LEFT);
        }
        assert_eq!(st.tick(Some(R | N), &s, 5004), DPAD_RIGHT);
        assert_eq!((st.tick(Some(0), &s, 5008), st.tick(None, &s, 5012)), (0, 0));
    }

    #[test]
    fn on_the_wheel_a_centre_takes_over_the_sides_of_buttons() {
        let s = ini("buttons = 1=A,3=LEFT,4=RIGHT");
        assert_eq!((sides(&s), owned(&s)), ((0, 0), 0), "without a centre, buttons= does it");
        let s = ini("buttons = 1=A,3=LEFT,4=RIGHT\nindicator_neutral = 5");
        assert_eq!((sides(&s), owned(&s)), ((L, R), L | R | N));
        let s = ini("buttons = 1=A,3=LEFT,4=RIGHT\nindicator_neutral = release");
        assert_eq!(owned(&s), L | R);
        let s = ini("buttons = 3=LEFT\nindicator_device = stalk\nindicator_left = 4\nindicator_neutral = 5");
        assert_eq!((sides(&s), owned(&s)), ((R, 0), 0), "another device's numbers are not the wheel's");
    }

    #[test]
    fn the_stalk_is_read_from_its_device() {
        let raw = |b| RawWheel { axes: [0; 8], buttons: b, pov: None };
        let e = Extra { indicator: Some(raw(R)), ..Extra::default() };
        let mut s = Settings::default();
        assert_eq!(buttons(Some(&raw(L)), &e, &s), Some(L));
        s.indicator_device = "stalk".into();
        assert_eq!(buttons(Some(&raw(L)), &e, &s), Some(R));
        assert_eq!(buttons(Some(&raw(L)), &Extra::default(), &s), None);
    }
}
