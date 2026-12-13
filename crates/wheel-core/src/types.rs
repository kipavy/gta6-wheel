//! Shared types.

/// How gears are selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GearMode {
    Automatic,
    Sequential,
    HPattern,
}

/// One DirectInput poll of the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawWheel {
    /// X Y Z Rx Ry Rz Slider0 Slider1, DirectInput range 0..=65535.
    pub axes: [i32; 8],
    /// Bit n-1 = button n.
    pub buttons: u128,
    /// Hat angle in hundredths of degrees, `None` when centred.
    pub pov: Option<u16>,
}

/// Normalised wheel state after axis mapping, inversion and pedal dead zones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelInput {
    /// -1..1 of the physical range.
    pub steer: f32,
    pub gas: f32,
    pub brake: f32,
    /// 0..1
    pub clutch: f32,
    pub buttons: u128,
    pub pov: Option<u16>,
}

/// What the virtual XInput pad reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PadOut {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
}

/// What the gearbox should do this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GearCommand {
    Automatic,
    /// -1 reverse, 0 neutral, 1..=6 forward.
    Hold(i32),
    /// Step this tick: -1, 0 or +1.
    Sequential(i32),
}

/// Result of one shifter update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShifterOut {
    pub command: GearCommand,
    pub clutch_disengaged: bool,
    pub mode: GearMode,
    /// Buttons used by the shifter, paddles and mode combo.
    pub consumed: u128,
    pub mode_changed: bool,
}
