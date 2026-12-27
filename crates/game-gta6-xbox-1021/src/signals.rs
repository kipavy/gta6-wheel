//! The turn signals of the player's car, set on or off directly, for a stalk that stays in place: a press of the game's
//! button only turns a signal round, and the game turns signals off by itself after a corner.
//!
//! The game's own script command does it (SET_VEHICLE_INDICATOR_LIGHTS), called on a game thread ([`crate::tick`]). Its
//! address and arguments, and the call that makes a script handle, are from VISE (https://github.com/letilav0/VISE,
//! MIT), checked in the image: docs/research/research-turn-signals.md.

/// Both signals as one word for the game thread: 0 = nothing asked.
fn pack(left: bool, right: bool) -> u32 {
    4 | u32::from(left) | u32::from(right) << 1
}

/// The calls for a request, as (left side?, on): what goes off first.
fn calls(request: u32) -> [(bool, bool); 2] {
    let (left, right) = ((true, request & 1 != 0), (false, request & 2 != 0));
    if left.1 {
        [right, left]
    } else {
        [left, right]
    }
}

#[cfg(not(windows))]
pub fn signals_ready() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_signals(left: bool, right: bool) {
    let _ = calls(pack(left, right));
}

#[cfg(windows)]
pub(crate) use imp::on_tick;
#[cfg(windows)]
pub use imp::{set_signals, signals_ready};

#[cfg(windows)]
mod imp {
    use super::{calls, pack};
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering::SeqCst};

    /// SET_VEHICLE_INDICATOR_LIGHTS(vehicle, left, on), as the scripts call it: it takes the vehicles' script lock.
    const SET_SIGNAL: usize = 0x4a9_38a0;
    const SET_SIGNAL_PROLOGUE: [u8; 16] =
        [0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce, 0x78, 0x41, 0x48];
    /// An entity's 16-byte script handle; mode 2 as GET_PED_IN_VEHICLE_SEAT calls it.
    const HANDLE_OF: usize = 0x2a_6520;
    const HANDLE_OF_PROLOGUE: [u8; 16] =
        [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0xc5, 0xf8, 0x57, 0xc0, 0x48, 0x89, 0xd6];

    type HandleOf = unsafe extern "win64" fn(u64, *mut [u64; 2], u32);
    type Command = unsafe extern "win64" fn(*mut Call);

    /// What a script command is given.
    #[repr(C)]
    struct Call {
        args: *mut u64,
        results: *mut u64,
        argc: i32,
        retc: i32,
        _pad: [u32; 10],
    }

    #[repr(C, align(16))]
    struct Cells([u64; 4]);

    /// 0: not tried, 1: installed, 2: refused (another build).
    static STATE: AtomicU8 = AtomicU8::new(0);
    static BASE: AtomicU64 = AtomicU64::new(0);
    static REQUEST: AtomicU32 = AtomicU32::new(0);
    static REQUEST_VEHICLE: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn on_tick() {
        if REQUEST.load(SeqCst) == 0 {
            return;
        }
        let request = REQUEST.swap(0, SeqCst);
        let v = REQUEST_VEHICLE.load(SeqCst);
        // Only while the player still drives that car.
        if request == 0 || v == 0 || v != crate::player::wheel_vehicle_and_handle().0 {
            return;
        }
        let base = BASE.load(SeqCst) as usize;
        // SAFETY: both functions' prologues were checked at install.
        let (handle_of, set): (HandleOf, Command) =
            unsafe { (std::mem::transmute(base + HANDLE_OF), std::mem::transmute(base + SET_SIGNAL)) };
        let mut handle = [0u64; 2];
        // SAFETY: the player's vehicle, on a game thread, as the game's own script commands call it.
        unsafe { handle_of(v, &mut handle, 2) };
        if handle == [0, 0] {
            return;
        }
        for (left, on) in calls(request) {
            let mut args = Cells([handle[0], handle[1], u64::from(left), u64::from(on)]);
            let mut results = Cells([0; 4]);
            let mut call =
                Call { args: args.0.as_mut_ptr(), results: results.0.as_mut_ptr(), argc: 4, retc: 0, _pad: [0; 10] };
            // SAFETY: a script command called as a script does, on a script's thread; its cells outlive the call.
            unsafe { set(&mut call) };
        }
    }

    fn install() -> Result<usize, String> {
        let base = crate::tick::image()?;
        crate::tick::check(base, SET_SIGNAL, &SET_SIGNAL_PROLOGUE)?;
        crate::tick::check(base, HANDLE_OF, &HANDLE_OF_PROLOGUE)?;
        BASE.store(base as u64, SeqCst);
        crate::tick::install(base)?;
        Ok(base)
    }

    /// Whether the signals can be set; the first call with the player driving looks for the game's function.
    pub fn signals_ready() -> bool {
        // Not before the player drives: the mod starts before the title image is loaded.
        if STATE.load(SeqCst) == 0 && crate::player::wheel_vehicle_and_handle().0 != 0 {
            let state = match install() {
                Ok(base) => {
                    wheel_core::log::line(format!("signals: set through the game's own function (base {base:#x})"));
                    1
                }
                Err(e) => {
                    wheel_core::log::line(format!("signals: not available, the stalk presses the D-pad: {e}"));
                    2
                }
            };
            STATE.store(state, SeqCst);
        }
        STATE.load(SeqCst) == 1
    }

    /// Sets both signals of the car the player drives, at the game's next tick.
    pub fn set_signals(left: bool, right: bool) {
        REQUEST_VEHICLE.store(crate::player::wheel_vehicle_and_handle().0, SeqCst);
        REQUEST.store(pack(left, right), SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_side_that_goes_off_does_first() {
        assert_eq!(calls(pack(true, false)), [(false, false), (true, true)]);
        assert_eq!(calls(pack(false, true)), [(true, false), (false, true)]);
        assert_eq!(calls(pack(false, false)), [(true, false), (false, false)]);
        assert!(pack(false, false) != 0, "turning both off is a request too");
    }
}
