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

/// What the virtual XInput pad reports (an `XINPUT_GAMEPAD`). The wheel sets the buttons, triggers and LX; the
/// fake wheel passes the real pad's other sticks through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PadOut {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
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

/// Player's car state, as reported by the game hook.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarState {
    pub rpm: f32,
    pub top_rpm: f32,
    pub gear: i32,
    /// 0..1 estimate of the road speed (a share of the car's top speed), unsigned.
    pub speed_fraction: f32,
    /// What `speed_fraction` reads with the engine at idle in the engaged gear (a stopped car in gear idles, so
    /// the estimate never reads 0 when stopped).
    pub idle_fraction: f32,
    /// Sequential: the gear the mod holds (-1 R, 1..), ahead of `gear` while the game shifts to it; None otherwise.
    pub seq_held: Option<i32>,
    /// The game refused a gear change this tick.
    pub refused: bool,
    /// Real wheel with a known steering lock: how far (wheel degrees) the wheel is past the game's full lock (the
    /// FFB end stop); 0 otherwise.
    pub past_lock_deg: f32,
    /// The vehicle's mass (kg) as the game reads it (real wheel, in the sanity range); None while not read: the FFB
    /// weight is then 1.0 (as before).
    pub mass_kg: Option<f32>,
    /// A directional impact being played (real wheel, `impacts = 1`): the jolt and the ms since it started.
    pub jolt: Option<(crate::impact::Jolt, u64)>,
    /// The tyres, the surface and damage (phase 2, real wheel, while driving, not in auto-drive); None: no tyre
    /// effects (as before).
    pub tyres: Option<crate::tyre::TyreFeel>,
    /// The road feel (`road_feel` > 0, with the tyres): the bump torque and the grain in place of the tyre texture;
    /// None: as before.
    pub road: Option<crate::road::RoadOut>,
    /// The device has a second periodic effect for the road texture: it then leaves the shake channel
    /// ([`Effects::road_magnitude`]). False (the device refused it): merged into the shake.
    pub road_channel: bool,
}

/// Force-feedback effect parameters, DirectInput units (0..=10000).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub spring_coeff: i32,
    pub spring_sat: u32,
    pub damper_coeff: i32,
    pub shake_magnitude: u32,
    pub shake_period_us: u32,
    /// The road texture (grain and thud) on its own periodic effect; 0 without one ([`CarState::road_channel`]).
    pub road_magnitude: u32,
    pub road_period_us: u32,
    /// The constant force (impacts), -10000..10000, + pushes the wheel right (clockwise); 0 with no impact.
    pub constant: i32,
}
