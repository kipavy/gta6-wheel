//! The game-thread tick: the GET_GAME_TIMER handler, which the game's scripts call every frame. Calls that must be made
//! on a game thread (the engine's stall, the turn signals) wait for it. One hook for all of them, installed with the
//! first that needs it.

use std::sync::Mutex;

use crate::gearbox::hook::{hook_entry, Regs};

const TICK: usize = 0x3e8_5810;
const TICK_PROLOGUE: [u8; 12] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce];

static INSTALLED: Mutex<bool> = Mutex::new(false);

unsafe extern "C" fn entered(_regs: *mut Regs) {
    crate::engine::on_tick();
    crate::signals::on_tick();
}

/// The title image, as the gearbox hook found it: it is recognised by bytes that hook has replaced since.
pub(crate) fn image() -> Result<usize, String> {
    match crate::gearbox::image_base() {
        0 => Err("the gearbox is not hooked".to_owned()),
        base => Ok(base),
    }
}

/// Whether the code at `rva` begins as it does in the build the mod knows.
pub(crate) fn check(base: usize, rva: usize, want: &[u8]) -> Result<(), String> {
    let mut found = vec![0u8; want.len()];
    if crate::image::read_into(base + rva, &mut found) && found == want {
        return Ok(());
    }
    Err(format!("bytes at base+{rva:#x} are {found:02x?}, expected {want:02x?}"))
}

/// Hooks the tick, once.
pub(crate) fn install(base: usize) -> Result<(), String> {
    let mut installed = INSTALLED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if *installed {
        return Ok(());
    }
    check(base, TICK, &TICK_PROLOGUE)?;
    // SAFETY: the image's code, its prologue just checked; installed once.
    unsafe { hook_entry(base + TICK, &TICK_PROLOGUE, entered) }.map_err(|e| e.to_string())?;
    *installed = true;
    Ok(())
}
