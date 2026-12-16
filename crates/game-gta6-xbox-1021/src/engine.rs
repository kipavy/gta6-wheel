//! Stopping and restarting the player's engine for the clutch stall (`stall = 1`). Addresses and calls from
//! docs/research/research-engine-state.md, confirmed in game.
//!
//! Two hooks, installed on the first use of the option (nothing is patched with `stall = 0`) and only when all three
//! prologues match: the GET_GAME_TIMER handler, which the game's scripts call every frame, to make the engine call on
//! a game thread; and the engine-start function, skipped for the stalled car (the game restarts an engine as soon as
//! its driver presses the throttle).

/// What the runtime wants of the engine of `vehicle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    None,
    Stop,
    Crank,
}

/// The request for a change of the stall: stalling stops the engine, ending it in the same car cranks it, and another
/// car (or none) is only let go of.
fn request_for(was: (u64, bool), now: (u64, bool)) -> Request {
    match (was, now) {
        ((_, false), (v, true)) if v != 0 => Request::Stop,
        ((a, true), (b, false)) if a == b => Request::Crank,
        ((a, true), (b, true)) if a != b && b != 0 => Request::Stop,
        _ => Request::None,
    }
}

/// Every tick: whether the player's engine should be stalled. `enabled` installs the hooks the first time. Returns
/// whether the engine can be stalled (hooks in place).
#[cfg(not(windows))]
pub fn set_stalled(_enabled: bool, _stalled: bool) -> bool {
    false
}

#[cfg(windows)]
pub use imp::set_stalled;

#[cfg(windows)]
mod imp {
    use super::{request_for, Request};
    use crate::gearbox::hook::{hook_entry, hook_gate, Regs};
    use crate::player::{ptr_ok, Mem};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering::SeqCst};
    use std::sync::Mutex;

    const TICK: usize = 0x3e8_5810;
    const TICK_PROLOGUE: [u8; 12] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce];
    const START: usize = 0x76_7660;
    const START_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57];
    const SET_ENGINE: usize = 0x1b8_a940;
    const SET_ENGINE_PROLOGUE: [u8; 10] = [0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x30];

    /// 0: not tried, 1: installed, 2: refused (another build).
    static STATE: AtomicU8 = AtomicU8::new(0);
    static BASE: AtomicU64 = AtomicU64::new(0);
    /// The stalled car and its engine component: starts of that component are skipped.
    static GATED: AtomicU64 = AtomicU64::new(0);
    static OURS: AtomicBool = AtomicBool::new(false);
    static REQUEST: AtomicU32 = AtomicU32::new(0);
    static REQUEST_VEHICLE: AtomicU64 = AtomicU64::new(0);
    static LAST: Mutex<(u64, bool)> = Mutex::new((0, false));

    type SetEngine = unsafe extern "win64" fn(u64, u8, u8, f32, u8);

    unsafe extern "C" fn game_tick(_regs: *mut Regs) {
        if REQUEST.load(SeqCst) == 0 {
            return;
        }
        let req = REQUEST.swap(0, SeqCst);
        let v = REQUEST_VEHICLE.load(SeqCst);
        // Only while the player still drives that car.
        if req == 0 || v == 0 || v != crate::player::wheel_vehicle_and_handle().0 {
            return;
        }
        // SAFETY: the function's prologue was checked at install.
        let f: SetEngine = unsafe { std::mem::transmute(BASE.load(SeqCst) as usize + SET_ENGINE) };
        OURS.store(true, SeqCst);
        // SAFETY: as the game's SET_VEHICLE_ENGINE_ON calls it, for the player's vehicle, on a game thread.
        unsafe {
            if req == 1 {
                f(v, 0, 1, -1.0, 1);
            } else {
                f(v, 1, 0, -1.0, 0);
            }
        }
        OURS.store(false, SeqCst);
    }

    unsafe extern "C" fn start_entered(regs: *mut Regs) -> u64 {
        // SAFETY: the thunk's saved registers, during this call.
        let c12 = unsafe { (*regs).rcx };
        let gated = GATED.load(SeqCst);
        u64::from(gated != 0 && c12 == gated && !OURS.load(SeqCst))
    }

    fn install() -> Result<usize, String> {
        // As the gearbox hook found it: the image is recognised by bytes that hook has replaced since.
        let base = crate::gearbox::image_base();
        if base == 0 {
            return Err("the gearbox is not hooked".to_owned());
        }
        for (rva, want) in
            [(SET_ENGINE, &SET_ENGINE_PROLOGUE[..]), (START, &START_PROLOGUE[..]), (TICK, &TICK_PROLOGUE[..])]
        {
            let mut found = vec![0u8; want.len()];
            if !crate::image::read_into(base + rva, &mut found) || found != want {
                return Err(format!("bytes at base+{rva:#x} are {found:02x?}, expected {want:02x?}"));
            }
        }
        BASE.store(base as u64, SeqCst);
        // SAFETY: the image's code, every prologue just checked; installed once.
        unsafe {
            hook_gate(base + START, &START_PROLOGUE, start_entered).map_err(|e| e.to_string())?;
            hook_entry(base + TICK, &TICK_PROLOGUE, game_tick).map_err(|e| e.to_string())?;
        }
        Ok(base)
    }

    /// The engine component of `vehicle`, through its drivetrain; 0 when the chain does not check out.
    fn engine_of(base: u64, vehicle: u64, handle: u32) -> u64 {
        let read = |at: u64, len: usize| {
            let mut b = vec![0u8; len];
            crate::image::read_into(at as usize, &mut b).then_some(b)
        };
        let m = Mem(&read);
        let Ok(d) = crate::player::drivetrain_of(&m, base, vehicle, handle) else { return 0 };
        m.u64(d.sim + 0x28)
            .filter(|&c| ptr_ok(c) && m.u64(c + 8).is_some_and(|v| v & !0xf == vehicle))
            .unwrap_or(0)
    }

    /// Every tick: whether the player's engine should be stalled. `enabled` installs the hooks the first time. Returns
    /// whether the engine can be stalled (hooks in place).
    pub fn set_stalled(enabled: bool, stalled: bool) -> bool {
        match STATE.load(SeqCst) {
            // Not before the player drives: the mod starts before the title image is loaded.
            0 if enabled && crate::player::wheel_vehicle_and_handle().0 != 0 => match install() {
                Ok(base) => {
                    wheel_core::log::line(format!("stall: engine hooks installed (base {base:#x})"));
                    STATE.store(1, SeqCst);
                }
                Err(e) => {
                    wheel_core::log::line(format!("stall: not available: {e}"));
                    STATE.store(2, SeqCst);
                    return false;
                }
            },
            1 => {}
            _ => return false,
        }
        let (vehicle, handle) = crate::player::wheel_vehicle_and_handle();
        let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut now = (vehicle, stalled && enabled && vehicle != 0);
        let request = request_for(*last, now);
        if request == Request::Stop {
            let c12 = engine_of(BASE.load(SeqCst), vehicle, handle);
            if c12 == 0 {
                // Without the engine's component the game would restart it at once: no stall.
                now.1 = false;
            } else {
                GATED.store(c12, SeqCst);
            }
        }
        if !now.1 {
            GATED.store(0, SeqCst);
        }
        let code = match request {
            Request::Stop if now.1 => 1,
            Request::Crank => 2,
            _ => 0,
        };
        if code != 0 {
            REQUEST_VEHICLE.store(vehicle, SeqCst);
            REQUEST.store(code, SeqCst);
        }
        *last = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalling_stops_the_engine_and_ending_it_cranks() {
        assert_eq!(request_for((5, false), (5, true)), Request::Stop);
        assert_eq!(request_for((5, true), (5, true)), Request::None);
        assert_eq!(request_for((5, true), (5, false)), Request::Crank);
    }

    #[test]
    fn another_car_or_none_is_only_let_go_of() {
        assert_eq!(request_for((5, true), (0, false)), Request::None);
        assert_eq!(request_for((5, true), (7, false)), Request::None);
        assert_eq!(request_for((0, false), (0, true)), Request::None);
        assert_eq!(request_for((5, true), (7, true)), Request::Stop);
    }
}
