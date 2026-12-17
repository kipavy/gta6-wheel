//! The boat the player drives, for the force feedback: its entity matrix as read now. Reads only.

/// Right, forward, up and position of the driven boat; None out of a boat, paused or unreadable.
#[cfg(windows)]
pub fn boat_frame() -> Option<[[f32; 3]; 4]> {
    use crate::player::{self, Stable, VehicleKind};
    let v = player::player_vehicle()?;
    if !v.driver || v.kind != VehicleKind::Boat || !player::game_in_play() {
        return None;
    }
    match player::read_matrix_stable(&player::read_guarded, v.ptr as u64) {
        Stable::Read(Some(m)) if m.plausible() => Some(m.rows),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn boat_frame() -> Option<[[f32; 3]; 4]> {
    None
}

/// The matrix of the car the player drives (for the HUD's G-meter); None otherwise.
#[cfg(windows)]
pub fn car_frame() -> Option<[[f32; 3]; 4]> {
    use crate::player::{self, Stable};
    let v = player::player_vehicle()?;
    if !v.wheel() {
        return None;
    }
    match player::read_matrix_stable(&player::read_guarded, v.ptr as u64) {
        Stable::Read(Some(m)) if m.plausible() => Some(m.rows),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn car_frame() -> Option<[[f32; 3]; 4]> {
    None
}
