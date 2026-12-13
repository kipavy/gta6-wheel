//! VODKA's game window: the top-level window of this process with class `larp`.

use windows_sys::Win32::Foundation::{BOOL, FALSE, HWND, LPARAM, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindow,
};

const CLASS: &str = "larp";

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut pid = 0u32;
    // SAFETY: `hwnd` comes from EnumWindows; `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: plain query, no pointer arguments.
    if pid != unsafe { GetCurrentProcessId() } {
        return TRUE;
    }
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is writable for its full length.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let len = usize::try_from(n).unwrap_or(0).min(buf.len());
    if String::from_utf16_lossy(&buf[..len]) == CLASS {
        // SAFETY: `lparam` is the `&mut Option<usize>` that `game_window` passed, alive for the whole enumeration.
        unsafe { *(lparam as *mut Option<usize>) = Some(hwnd as usize) };
        return FALSE;
    }
    TRUE
}

/// The game window, if it exists yet.
pub fn game_window() -> Option<HWND> {
    let mut found: Option<usize> = None;
    // SAFETY: `enum_cb` only writes `found` through the lparam, which outlives the call.
    unsafe { EnumWindows(Some(enum_cb), &mut found as *mut Option<usize> as LPARAM) };
    found.map(|h| h as HWND)
}

/// Whether `hwnd` still names a window.
pub fn exists(hwnd: HWND) -> bool {
    // SAFETY: IsWindow accepts any handle value.
    unsafe { IsWindow(hwnd) != 0 }
}

/// Whether the game window is the foreground window.
pub fn focused(hwnd: HWND) -> bool {
    // SAFETY: plain query, no arguments.
    unsafe { GetForegroundWindow() == hwnd }
}
