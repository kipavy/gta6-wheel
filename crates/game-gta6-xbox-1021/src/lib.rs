//! Gearbox hook, car state and the player's vehicle for GTA VI, Xbox Series build 1.0.2.1.
//!
//! The gearbox code is adapted from Manual-6 (https://github.com/jackonick/Manual-6),
//! GPL-3.0-or-later; see `gearbox/mod.rs` and `gearbox/hook.rs`. The player-vehicle detection is ported from
//! VODKA (https://github.com/skuza-oss/vodka), GPL-3.0; see `player.rs`.

mod autodrive;
mod autodrive_scan;
mod boat;
mod engine;
pub mod gearbox;
pub mod image;
mod impacts;
pub mod player;
mod research;
mod road;
mod signals;
mod slowmo;
mod steering;
#[cfg(windows)]
mod tick;
mod timescale;
mod tyres;
mod vehicle;
mod wheel_anim;

#[cfg(windows)]
pub use gearbox::install;
pub use gearbox::{
    drain_log, finder_diagnostic, forward_gears, gearbox_identity, gearbox_waiting, player_car, set_clutch_slip, set_driver,
};
pub use player::{game_in_play, player_vehicle, vehicle_motion, PlayerVehicle, VehicleKind};
pub use impacts::{latest_jolt, retracted_jolt, set_impacts, set_impacts_riding};
pub use slowmo::{slow_motion_within, time_factor};
pub use autodrive::{autodrive_on, autodrive_steer};
pub use engine::set_stalled;
pub use signals::{set_signals, signals_ready};
pub use boat::{boat_frame, car_frame};
pub use steering::{direct_installed, set_steer_direct};
pub use research::{set_commanded, set_research};
pub use tyres::{research_mark, road_read, set_tyre_sat, tyre_state};
pub use vehicle::{player_linked, player_mass, player_steer_lock};
pub use wheel_anim::{set_wheel_angle, wheel_anim_installed};
