//! Pad + keyboard as a wheel, for testing without a wheel (`fake_wheel = 1`).

use wheel_core::types::{PadOut, RawWheel};

/// Internal button numbers (1-based, bit n-1 of `RawWheel::buttons`).
pub const BTN_REVERSE: u8 = 10;
/// Gear n (1..=6) is button `BTN_GEAR0 + n`.
pub const BTN_GEAR0: u8 = 10;

#[derive(Default)]
pub struct FakeWheel {
    latched: Option<i32>,
}

impl FakeWheel {
    pub(crate) fn compose(&mut self, _pad: PadOut, _key_down: &dyn Fn(i32) -> bool) -> RawWheel {
        let _ = self.latched;
        RawWheel { axes: [0; 8], buttons: 0, pov: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(n: u8) -> u128 {
        1u128 << (n - 1)
    }

    #[test]
    fn fake_wheel_latches_digits() {
        let mut f = FakeWheel::default();
        let pad = PadOut::default();
        let gears = (1..=6).fold(bit(BTN_REVERSE), |m, g| m | bit(BTN_GEAR0 + g));
        let three = f.compose(pad, &|vk| vk == i32::from(b'3'));
        assert_eq!(three.buttons & gears, bit(BTN_GEAR0 + 3));
        let released = f.compose(pad, &|_| false);
        assert_eq!(released.buttons & gears, bit(BTN_GEAR0 + 3));
        let nine = f.compose(pad, &|vk| vk == i32::from(b'9'));
        assert_eq!(nine.buttons & gears, bit(BTN_REVERSE));
        let zero = f.compose(pad, &|vk| vk == i32::from(b'0'));
        assert_eq!(zero.buttons & gears, 0);
        assert_eq!(f.compose(pad, &|_| false).buttons & gears, 0);
    }
}
