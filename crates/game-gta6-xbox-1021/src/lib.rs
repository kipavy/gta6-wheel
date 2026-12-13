//! Gearbox hook and car state for GTA VI, Xbox Series build 1.0.2.1.
//!
//! The gearbox code is adapted from Manual-6 (https://github.com/jackonick/Manual-6),
//! GPL-3.0-or-later; see `gearbox/mod.rs` and `gearbox/hook.rs`.

pub mod gearbox;
pub mod image;

#[cfg(windows)]
pub use gearbox::install;
pub use gearbox::{drain_log, player_car, set_driver};
