//! VODKA's game window: the top-level window of this process with class `larp`. Some setups name it otherwise
//! (seen 2026-12-16: VODKA 0.7.1, no `larp` window at all); then the largest visible window of this process that is
//! neither owned, a tool window nor the mod's own menu overlay stands in for it.

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
};

const CLASS: &str = "larp";
/// The menu overlay's class (`overlay.rs`): never the game window.
const OVERLAY_CLASS: &str = "gta6_wheel_menu";

/// One top-level window of this process.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub hwnd: usize,
    pub class: String,
    pub visible: bool,
    pub owned: bool,
    pub tool: bool,
    pub width: i32,
    pub height: i32,
}

impl Candidate {
    fn area(&self) -> i64 {
        i64::from(self.width.max(0)) * i64::from(self.height.max(0))
    }

    /// For the log: `class 1920x1080 [hidden] [owned] [tool]`.
    pub fn describe(&self) -> String {
        let mut s = format!("{} {}x{}", self.class, self.width, self.height);
        if !self.visible {
            s.push_str(" hidden");
        }
        if self.owned {
            s.push_str(" owned");
        }
        if self.tool {
            s.push_str(" tool");
        }
        s
    }
}

/// How the game window was picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// The `larp` window.
    Class,
    /// No `larp` window: the largest plain visible window of the process.
    Largest,
}

/// The game window among this process's top-level windows: the `larp` one, else the largest visible one that is not
/// owned, not a tool window, not the menu overlay and not empty.
pub fn pick(all: &[Candidate]) -> Option<(usize, Found)> {
    if let Some(c) = all.iter().find(|c| c.class == CLASS) {
        return Some((c.hwnd, Found::Class));
    }
    all.iter()
        .filter(|c| c.visible && !c.owned && !c.tool && c.class != OVERLAY_CLASS && c.class != crate::hud::CLASS && c.area() > 0)
        .max_by_key(|c| c.area())
        .map(|c| (c.hwnd, Found::Largest))
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut pid = 0u32;
    // SAFETY: `hwnd` comes from EnumWindows; `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    // SAFETY: plain query, no pointer arguments.
    if pid != unsafe { GetCurrentProcessId() } {
        return TRUE;
    }
    let mut buf = [0u16; 128];
    // SAFETY: `buf` is writable for its full length.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let len = usize::try_from(n).unwrap_or(0).min(buf.len());
    let mut r: RECT = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: `r` is a valid out pointer; a failed call leaves it empty.
    unsafe { GetWindowRect(hwnd, &mut r) };
    // SAFETY: plain queries on a handle EnumWindows gave.
    let (visible, owned, ex) = unsafe {
        (IsWindowVisible(hwnd) != 0, !GetWindow(hwnd, GW_OWNER).is_null(), GetWindowLongW(hwnd, GWL_EXSTYLE) as u32)
    };
    let c = Candidate {
        hwnd: hwnd as usize,
        class: String::from_utf16_lossy(&buf[..len]),
        visible,
        owned,
        tool: ex & WS_EX_TOOLWINDOW != 0,
        width: r.right - r.left,
        height: r.bottom - r.top,
    };
    // SAFETY: `lparam` is the `&mut Vec<Candidate>` that `candidates` passed, alive for the whole enumeration.
    unsafe { (*(lparam as *mut Vec<Candidate>)).push(c) };
    TRUE
}

/// This process's top-level windows.
pub fn candidates() -> Vec<Candidate> {
    let mut all: Vec<Candidate> = Vec::new();
    // SAFETY: `enum_cb` only pushes to `all` through the lparam, which outlives the call.
    unsafe { EnumWindows(Some(enum_cb), &mut all as *mut Vec<Candidate> as LPARAM) };
    all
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

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: usize, class: &str, w: i32, h: i32) -> Candidate {
        Candidate { hwnd, class: class.into(), visible: true, owned: false, tool: false, width: w, height: h }
    }

    #[test]
    fn larp_wins_even_if_smaller_or_hidden() {
        let mut larp = win(2, "larp", 800, 600);
        larp.visible = false;
        let all = [win(1, "Other", 3840, 2160), larp];
        assert_eq!(pick(&all), Some((2, Found::Class)));
    }

    #[test]
    fn without_larp_the_largest_plain_visible_window() {
        let mut hidden = win(1, "Big", 5000, 5000);
        hidden.visible = false;
        let mut owned = win(2, "Owned", 4000, 4000);
        owned.owned = true;
        let mut tool = win(3, "Tool", 4000, 4000);
        tool.tool = true;
        let all = [
            hidden,
            owned,
            tool,
            win(4, OVERLAY_CLASS, 3840, 2160),
            win(5, "SplashLike", 640, 480),
            win(6, "GameClass", 1920, 1080),
        ];
        assert_eq!(pick(&all), Some((6, Found::Largest)));
    }

    #[test]
    fn nothing_usable_is_none() {
        let mut hidden = win(1, "X", 100, 100);
        hidden.visible = false;
        assert_eq!(pick(&[hidden, win(2, OVERLAY_CLASS, 100, 100), win(3, "Empty", 0, 0)]), None);
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn describe_lists_flags() {
        let mut c = win(1, "C", 10, 20);
        c.visible = false;
        c.tool = true;
        assert_eq!(c.describe(), "C 10x20 hidden tool");
    }
}
