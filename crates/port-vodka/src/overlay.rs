//! The in-game menu's overlay: a window of our own, the size of the menu panel, placed inside the game window's
//! client rect; never the game's renderer.
//!
//! A top-level popup (layered, click-through, tool window, never activated, topmost) on its own thread with its own
//! message loop, drawn with `UpdateLayeredWindow` from a 32-bit premultiplied-alpha DIB. Rects are drawn in Rust on
//! the DIB's pixels; text is drawn by GDI (white on black, greyscale antialiasing) into a scratch DIB and used as
//! coverage. It follows the game window (checked every 250 ms) and is shown only while the menu is open and the game
//! window is the foreground window. A failure to create it, or 5 failed paints in a row, is logged and turns the menu
//! off ([`failed`]).

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};

use wheel_core::log;
use wheel_core::menu::{self, Lang, Row, Tone};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, GetCurrentObject, OBJ_FONT, CreateDIBSection, CreateFontIndirectW, DeleteDC, DeleteObject, DrawTextW,
    GdiFlush, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
    BITMAPINFO, BI_RGB, BLENDFUNCTION, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HFONT, HGDIOBJ, LOGFONTW, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetForegroundWindow, GetMessageW, PostMessageW,
    RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow, HWND_TOPMOST,
    MA_NOACTIVATE, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_APP,
    WM_MOUSEACTIVATE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

/// What to draw while the menu is open.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub lang: Lang,
    pub selected: usize,
    /// `menu_key` (named in the footer: it closes the menu).
    pub menu_key: u8,
    pub rows: Vec<Row>,
}

struct Shared {
    /// The game window (0: none).
    game: usize,
    /// `None`: closed.
    frame: Option<Frame>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { game: 0, frame: None });
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);

const WM_SYNC: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
/// How often the window follows the game window and checks the foreground.
const FOLLOW_MS: u32 = 250;
/// Paints failing in a row before the menu is turned off.
const MAX_PAINT_FAILURES: u32 = 5;

/// Starts the overlay thread (once); its window is created there.
pub fn start() {
    if STARTED.swap(true, SeqCst) {
        return;
    }
    if let Err(e) = std::thread::Builder::new().name("gta6_wheel menu".into()).spawn(run) {
        log::line(format!("menu: overlay thread not started ({e}); the menu is off"));
        FAILED.store(true, SeqCst);
    }
}

/// The overlay could not be made: the menu stays closed.
pub fn failed() -> bool {
    FAILED.load(SeqCst)
}

/// The game window and what to draw (`None`: closed). Runtime thread.
pub fn set(game: usize, frame: Option<Frame>) {
    {
        let mut s = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        s.game = game;
        s.frame = frame;
    }
    let w = WINDOW.load(SeqCst);
    if w != 0 {
        // SAFETY: posting to our own window (a stale handle only makes the call fail).
        unsafe { PostMessageW(w as HWND, WM_SYNC, 0, 0) };
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    // SAFETY: the arguments as Windows gave them.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn create() -> Result<HWND, String> {
    let class = wide("gta6_wheel_menu");
    let title = wide("gta6_wheel menu");
    // SAFETY: a null name gives the exe module; the class and window are ours, their strings outlive the calls.
    unsafe {
        let hinst = GetModuleHandleW(core::ptr::null());
        let mut wc: WNDCLASSEXW = core::mem::zeroed();
        wc.cbSize = core::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.lpszClassName = class.as_ptr();
        if RegisterClassExW(&wc) == 0 {
            return Err(format!("RegisterClassExW error {}", GetLastError()));
        }
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            hinst,
            core::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!("CreateWindowExW error {}", GetLastError()));
        }
        Ok(hwnd)
    }
}

fn run() {
    let hwnd = match create() {
        Ok(h) => h,
        Err(e) => {
            log::line(format!("menu: overlay window not created ({e}); the menu is off"));
            FAILED.store(true, SeqCst);
            return;
        }
    };
    WINDOW.store(hwnd as usize, SeqCst);
    log::line("menu: overlay window ready");
    let mut painter = Painter::default();
    // SAFETY: our window, on its own thread.
    unsafe { SetTimer(hwnd, TIMER_ID, FOLLOW_MS, None) };
    painter.sync(hwnd);
    // SAFETY: a plain message loop on this thread; `msg` is a valid MSG.
    unsafe {
        let mut msg: MSG = core::mem::zeroed();
        loop {
            let r = GetMessageW(&mut msg, core::ptr::null_mut(), 0, 0);
            if r == 0 || r == -1 {
                break;
            }
            if msg.hwnd == hwnd && (msg.message == WM_SYNC || msg.message == WM_TIMER) {
                painter.sync(hwnd);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// The game window's client rect on screen: x, y, width, height (`None`: gone or empty).
pub(crate) fn client_rect(game: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: plain queries with valid out pointers; a stale handle only makes them fail.
    let ok = unsafe { GetClientRect(game, &mut rc) != 0 && ClientToScreen(game, &mut pt) != 0 };
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    (ok && (1..=16384).contains(&w) && (1..=16384).contains(&h)).then_some((pt.x, pt.y, w, h))
}

/// A 32-bit top-down DIB section selected into its own memory DC.
pub(crate) struct Surface {
    pub(crate) dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    /// The DC's own font, selected back before any of ours is deleted.
    font0: HGDIOBJ,
    bits: *mut u32,
    pub(crate) w: i32,
    pub(crate) h: i32,
}

impl Surface {
    pub(crate) fn new(w: i32, h: i32) -> Option<Surface> {
        // SAFETY: GDI object creation with valid arguments; every object is released on failure or in Drop.
        unsafe {
            let screen = GetDC(core::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(core::ptr::null_mut(), screen);
            if dc.is_null() {
                return None;
            }
            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader.biSize = core::mem::size_of_val(&bmi.bmiHeader) as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as _;
            let mut bits: *mut c_void = core::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, core::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            let font0 = GetCurrentObject(dc, OBJ_FONT as _);
            Some(Surface { dc, bmp, old, font0, bits: bits.cast(), w, h })
        }
    }

    pub(crate) fn pixels(&mut self) -> &mut [u32] {
        let n = (self.w.max(0) as usize) * (self.h.max(0) as usize);
        // SAFETY: the DIB section holds w * h 32-bit pixels for as long as the bitmap lives (as long as self).
        unsafe { core::slice::from_raw_parts_mut(self.bits, n) }
    }

    /// Selects the DC's own font back (none of ours stays selected in it).
    pub(crate) fn restore_font(&self) {
        if !self.font0.is_null() {
            // SAFETY: our DC and the font it was created with.
            unsafe { SelectObject(self.dc, self.font0) };
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.restore_font();
        // SAFETY: our own DC and bitmap, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// The fonts at one scale.
struct Fonts {
    scale: i32,
    title: HFONT,
    small: HFONT,
    group: HFONT,
    label: HFONT,
    value: HFONT,
}

pub(crate) fn font(px: i32, weight: i32) -> HFONT {
    // SAFETY: a zeroed LOGFONTW is valid; the face name fits its 32 units.
    unsafe {
        let mut lf: LOGFONTW = core::mem::zeroed();
        lf.lfHeight = -px.max(6);
        lf.lfWeight = weight;
        lf.lfCharSet = DEFAULT_CHARSET as _;
        lf.lfQuality = ANTIALIASED_QUALITY as _;
        for (d, s) in lf.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *d = s;
        }
        CreateFontIndirectW(&lf)
    }
}

impl Fonts {
    fn new(k: f32) -> Fonts {
        let px = |v: f32| (v * k).round() as i32;
        Fonts {
            scale: (k * 1000.0) as i32,
            title: font(px(30.0), 600),
            small: font(px(14.0), 400),
            group: font(px(13.0), 700),
            label: font(px(17.0), 400),
            value: font(px(17.0), 600),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.small, self.group, self.label, self.value] {
            if !f.is_null() {
                // SAFETY: our own font; the only DC it is selected into (the scratch) has its own font selected back
                // first (Painter::paint before replacing the fonts, Surface::drop before deleting the DC).
                unsafe { DeleteObject(f) };
            }
        }
    }
}

const BG: u32 = 0x101418;
const BG_ALPHA: u32 = 217; // 85 %
const WHITE: u32 = 0xF2F5F7;
const GREY: u32 = 0x8C98A4;
const DIM: u32 = 0x6B7785;
const PINK: u32 = 0xFF2E88;
const TEAL: u32 = 0x2EE6D6;

/// Premultiplied-alpha pixels to draw on.
pub(crate) struct Canvas<'a> {
    pub(crate) px: &'a mut [u32],
    pub(crate) w: i32,
    pub(crate) h: i32,
}

impl Canvas<'_> {
    /// `rgb` at `a` (0..255) over the pixel.
    fn blend(&mut self, x: i32, y: i32, rgb: u32, a: u32) {
        if a == 0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let i = y as usize * self.w as usize + x as usize;
        let Some(p) = self.px.get_mut(i) else { return };
        let a = a.min(255);
        let inv = 255 - a;
        let d = *p;
        let ch = |shift: u32| ((rgb >> shift) & 255) * a / 255 + ((d >> shift) & 255) * inv / 255;
        let na = a + (d >> 24) * inv / 255;
        *p = (na.min(255) << 24) | (ch(16).min(255) << 16) | (ch(8).min(255) << 8) | ch(0).min(255);
    }

    /// A rounded rectangle, antialiased edges.
    pub(crate) fn round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, rgb: u32, a: u32) {
        let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        let r = r.min(w as f32 / 2.0).min(h as f32 / 2.0).max(0.0);
        for py in y.max(0)..(y + h).min(self.h) {
            for px in x.max(0)..(x + w).min(self.w) {
                let cov = if r < 1.0 {
                    1.0
                } else {
                    let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                    let dx = (x0 + r - fx).max(fx - (x1 - r)).max(0.0);
                    let dy = (y0 + r - fy).max(fy - (y1 - r)).max(0.0);
                    (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0)
                };
                self.blend(px, py, rgb, (a as f32 * cov).round() as u32);
            }
        }
    }

    /// A horizontal pink-to-teal line.
    fn gradient(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let lerp = |a: u32, b: u32, t: f32| {
            let c = |s: u32| {
                let (p, q) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
                ((p + (q - p) * t).round() as u32).min(255) << s
            };
            c(16) | c(8) | c(0)
        };
        for px in x..x + w {
            let t = if w > 1 { (px - x) as f32 / (w - 1) as f32 } else { 0.0 };
            let rgb = lerp(PINK, TEAL, t);
            for py in y..y + h {
                self.blend(px, py, rgb, 255);
            }
        }
    }

    /// The scratch's text coverage (`mask`, `mw` pixels wide; w x h from its top left) drawn at (x, y).
    pub(crate) fn coverage(&mut self, mask: &[u32], mw: i32, w: i32, h: i32, x: i32, y: i32, rgb: u32) {
        for j in 0..h {
            for i in 0..w {
                let Some(&m) = mask.get(j as usize * mw.max(0) as usize + i as usize) else { continue };
                let c = (m & 255).max((m >> 8) & 255).max((m >> 16) & 255);
                if c > 0 {
                    self.blend(x + i, y + j, rgb, c);
                }
            }
        }
    }
}

/// The menu's scale: 1 on a 1080p client area, less if the whole panel (header, groups, rows, hint, footer: the
/// heights `paint` uses) would be taller than the client area.
fn fit_scale(client_h: i32, groups: i32, rows: i32) -> f32 {
    let natural = (80 + 3 + 8 + groups * 30 + rows * 34 + 22 + 56) as f32;
    let h = client_h as f32;
    (h / 1080.0).min(h / (natural + 8.0)).clamp(0.5, 4.0)
}

#[derive(Default)]
struct Painter {
    visible: bool,
    /// What is on screen: where and what.
    shown: Option<((i32, i32, i32, i32), Frame)>,
    surface: Option<Surface>,
    scratch: Option<Surface>,
    fonts: Option<Fonts>,
    /// Paints failed in a row (5: the menu is turned off).
    paint_failures: u32,
}

impl Painter {
    fn sync(&mut self, hwnd: HWND) {
        // Turned off (too many failed paints): hidden for good, even if GDI recovers.
        if failed() {
            self.hide(hwnd);
            return;
        }
        let (game, frame) = {
            let s = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
            (s.game, s.frame.clone())
        };
        // SAFETY: plain query.
        let foreground = game != 0 && unsafe { GetForegroundWindow() } as usize == game;
        let rect = if foreground { client_rect(game as HWND) } else { None };
        match (frame, rect) {
            (Some(f), Some(r)) => {
                let same = self.visible && self.shown.as_ref().is_some_and(|(sr, sf)| *sr == r && *sf == f);
                if same {
                    return;
                }
                if self.paint(hwnd, r, &f) {
                    self.paint_failures = 0;
                    self.shown = Some((r, f));
                    if !self.visible {
                        self.visible = true;
                        // SAFETY: our window; shown without activation, kept on top.
                        unsafe {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        }
                    }
                } else {
                    // SAFETY: plain query.
                    let err = unsafe { GetLastError() };
                    self.hide(hwnd);
                    self.paint_failures += 1;
                    if self.paint_failures == MAX_PAINT_FAILURES {
                        log::line(format!(
                            "menu: overlay not drawn {MAX_PAINT_FAILURES} times in a row (GDI error {err}); the menu is off"
                        ));
                        FAILED.store(true, SeqCst);
                    }
                }
            }
            _ => self.hide(hwnd),
        }
    }

    fn hide(&mut self, hwnd: HWND) {
        if self.visible {
            self.visible = false;
            self.shown = None;
            // SAFETY: our window.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
    }

    /// Text width in pixels.
    fn measure(&mut self, s: &str, font: HFONT) -> i32 {
        let Some(sc) = self.scratch.as_mut() else { return 0 };
        let mut buf: Vec<u16> = s.encode_utf16().collect();
        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: our DC and font; `buf` and `rc` valid for the call.
        unsafe {
            SelectObject(sc.dc, font);
            DrawTextW(sc.dc, buf.as_mut_ptr(), buf.len() as i32, &mut rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        }
        rc.right - rc.left
    }

    /// One line of text in `rgb`, left-aligned in the box (x, y, w, h), vertically centred, cut with an ellipsis.
    fn text(&mut self, s: &str, font: HFONT, rgb: u32, (x, y, w, h): (i32, i32, i32, i32)) {
        let (Some(sc), Some(main)) = (self.scratch.as_mut(), self.surface.as_mut()) else { return };
        let (w, h) = (w.min(sc.w), h.min(sc.h));
        if w <= 0 || h <= 0 {
            return;
        }
        let sw = sc.w;
        // SAFETY: flush GDI's pending drawing before touching the pixels.
        unsafe { GdiFlush() };
        {
            let px = sc.pixels();
            for j in 0..h {
                let start = j as usize * sw as usize;
                if let Some(row) = px.get_mut(start..start + w as usize) {
                    row.fill(0);
                }
            }
        }
        let mut buf: Vec<u16> = s.encode_utf16().collect();
        let mut rc = RECT { left: 0, top: 0, right: w, bottom: h };
        // SAFETY: our DC, font and buffers; the scratch is reselected to no font change needed.
        unsafe {
            SelectObject(sc.dc, font);
            SetTextColor(sc.dc, 0x00FF_FFFF);
            SetBkMode(sc.dc, TRANSPARENT as _);
            DrawTextW(
                sc.dc,
                buf.as_mut_ptr(),
                buf.len() as i32,
                &mut rc,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            GdiFlush();
        }
        let (mw, mh) = (main.w, main.h);
        let mask: &[u32] = sc.pixels();
        let mut canvas = Canvas { px: main.pixels(), w: mw, h: mh };
        canvas.coverage(mask, sw, w, h, x, y, rgb);
    }

    /// Draws the frame into a panel-sized surface and puts it on screen at the panel's place in the client rect.
    fn paint(&mut self, hwnd: HWND, (x, y, w, h): (i32, i32, i32, i32), f: &Frame) -> bool {
        // Layout, scaled by the client height (1080p = 1).
        // Smaller still when the rows would not fit the client height otherwise.
        let groups = 1 + f.rows.windows(2).filter(|p| p.first().map(|a| a.group) != p.get(1).map(|b| b.group)).count() as i32;
        let k = fit_scale(h, groups, f.rows.len() as i32);
        let s = |v: f32| (v * k).round() as i32;
        let margin = s(56.0);
        let panel_w = s(500.0).min(w - 2 * margin).max(s(200.0)).min(w).max(1);
        let pad = s(28.0);
        let header_h = s(26.0) + s(40.0) + s(14.0);
        let line_h = s(3.0);
        let group_h = s(30.0);
        let row_h = s(34.0);
        let hint_h = s(22.0);
        let footer_h = s(16.0) + s(40.0);
        let panel_h = (header_h + line_h + s(8.0) + groups * group_h + f.rows.len() as i32 * row_h + hint_h + footer_h)
            .min(h)
            .max(1);
        // Where the panel sits in the client rect: the left third, vertically centred.
        let (ox, oy) = (margin.min((w - panel_w).max(0)), ((h - panel_h) / 2).max(0));
        // From here on the surface is the panel: drawn from its own top left.
        let (w, h) = (panel_w, panel_h);
        let (px0, py0) = (0, 0);
        if self.surface.as_ref().is_none_or(|sf| sf.w != w || sf.h != h) {
            self.surface = None;
            self.surface = Surface::new(w, h);
        }
        if self.scratch.as_ref().is_none_or(|sc| sc.w != panel_w || sc.h != s(64.0)) {
            self.scratch = None;
            self.scratch = Surface::new(panel_w, s(64.0).max(1));
        }
        if self.fonts.as_ref().is_none_or(|ft| ft.scale != (k * 1000.0) as i32) {
            // None of the old fonts stays selected in the scratch DC when they are deleted.
            if let Some(sc) = self.scratch.as_ref() {
                sc.restore_font();
            }
            self.fonts = Some(Fonts::new(k));
        }
        let (Some(_), Some(_), Some(fonts)) = (self.surface.as_ref(), self.scratch.as_ref(), self.fonts.as_ref()) else {
            return false;
        };
        let (f_title, f_small, f_group, f_label, f_value) = (fonts.title, fonts.small, fonts.group, fonts.label, fonts.value);
        // SAFETY: flush before writing the pixels.
        unsafe { GdiFlush() };
        if let Some(sf) = self.surface.as_mut() {
            sf.pixels().fill(0);
        }
        let (cx0, cx1) = (px0 + pad, px0 + panel_w - pad);
        let content_w = (cx1 - cx0).max(1);

        if let Some(sf) = self.surface.as_mut() {
            let mut c = Canvas { px: sf.pixels(), w, h };
            c.round_rect(px0, py0, panel_w, panel_h, s(14.0) as f32, BG, BG_ALPHA);
        }

        // Header: title, version, accent line.
        let mut yy = py0 + s(26.0);
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let vw = self.measure(&version, f_small);
        self.text(menu::title(f.lang), f_title, WHITE, (cx0, yy, content_w - vw - s(12.0), s(40.0)));
        self.text(&version, f_small, GREY, (cx1 - vw, yy + s(8.0), vw + 2, s(28.0)));
        yy += s(40.0) + s(14.0);
        if let Some(sf) = self.surface.as_mut() {
            let mut c = Canvas { px: sf.pixels(), w, h };
            c.gradient(cx0, yy, content_w, line_h);
        }
        yy += line_h + s(8.0);

        // Rows, grouped.
        let mut last_group = None;
        for (i, row) in f.rows.iter().enumerate() {
            if last_group != Some(row.group) {
                last_group = Some(row.group);
                let title = row.group.title(f.lang).to_uppercase();
                self.text(&title, f_group, GREY, (cx0, yy + s(10.0), content_w, group_h - s(10.0)));
                yy += group_h;
            }
            let selected = i == f.selected;
            let this_h = if selected { row_h + hint_h } else { row_h };
            if selected {
                if let Some(sf) = self.surface.as_mut() {
                    let mut c = Canvas { px: sf.pixels(), w, h };
                    c.round_rect(px0 + s(10.0), yy, panel_w - s(20.0), this_h, s(8.0) as f32, 0xFFFFFF, 18);
                    c.round_rect(px0 + s(10.0), yy + s(6.0), s(4.0), this_h - s(12.0), s(2.0) as f32, PINK, 255);
                }
            }
            let value_rgb = match row.tone {
                Tone::On => TEAL,
                Tone::Off => DIM,
                Tone::Plain => WHITE,
            };
            let vw = self.measure(&row.value, f_value);
            let arrows = if selected { s(22.0) } else { 0 };
            let vx = cx1 - arrows - vw;
            self.text(row.label, f_label, WHITE, (cx0, yy, (vx - cx0 - s(12.0)).max(1), row_h));
            self.text(&row.value, f_value, value_rgb, (vx, yy, vw + 2, row_h));
            if selected {
                let aw = self.measure("‹", f_value);
                self.text("‹", f_value, PINK, (vx - s(10.0) - aw, yy, aw + 2, row_h));
                self.text("›", f_value, PINK, (cx1 - aw, yy, aw + 2, row_h));
                self.text(row.hint, f_small, GREY, (cx0, yy + row_h - s(6.0), content_w, hint_h));
            }
            yy += this_h;
        }
        if f.rows.get(f.selected).is_none() {
            yy += hint_h;
        }

        // Footer.
        yy += s(12.0);
        if let Some(sf) = self.surface.as_mut() {
            let mut c = Canvas { px: sf.pixels(), w, h };
            c.round_rect(cx0, yy, content_w, s(1.0).max(1), 0.0, 0xFFFFFF, 30);
        }
        yy += s(4.0);
        self.text(&menu::footer(f.lang, f.menu_key), f_small, GREY, (cx0, yy, content_w, s(40.0)));

        // On screen.
        let Some(sf) = self.surface.as_ref() else { return false };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let dst = POINT { x: x + ox, y: y + oy };
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        // SAFETY: our window and surface; every pointer valid for the call.
        unsafe {
            GdiFlush();
            let screen = GetDC(core::ptr::null_mut());
            let ok = UpdateLayeredWindow(hwnd, screen, &dst, &size, sf.dc, &src, 0, &blend, ULW_ALPHA) != 0;
            ReleaseDC(core::ptr::null_mut(), screen);
            ok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_shrinks_to_fit_its_rows() {
        assert_eq!(fit_scale(1080, 3, 10), 1.0);
        let k = fit_scale(1080, 7, 25);
        assert!(k < 1.0 && (80.0 + 11.0 + 210.0 + 850.0 + 78.0) * k <= 1080.0, "{k}");
    }

    #[test]
    fn blending_is_premultiplied_over() {
        let mut px = vec![0u32; 4];
        let mut c = Canvas { px: &mut px, w: 2, h: 2 };
        c.blend(0, 0, 0xFF0000, 255);
        c.blend(1, 0, 0xFFFFFF, 128);
        c.blend(5, 5, 0xFFFFFF, 255);
        c.blend(-1, 0, 0xFFFFFF, 255);
        assert_eq!(px[0], 0xFFFF_0000);
        assert_eq!(px[1], 0x8080_8080, "half white: premultiplied");
        assert_eq!((px[2], px[3]), (0, 0), "outside: untouched");
        // 85 % dark over nothing, then white text at full coverage over it.
        let mut px = vec![0u32; 1];
        let mut c = Canvas { px: &mut px, w: 1, h: 1 };
        c.blend(0, 0, BG, BG_ALPHA);
        assert_eq!(px[0] >> 24, BG_ALPHA);
        let mut c = Canvas { px: &mut px, w: 1, h: 1 };
        c.blend(0, 0, 0xFFFFFF, 255);
        assert_eq!(px[0], 0xFFFF_FFFF);
    }

    #[test]
    fn rounded_corners_are_transparent_and_the_inside_is_solid() {
        let mut px = vec![0u32; 20 * 20];
        let mut c = Canvas { px: &mut px, w: 20, h: 20 };
        c.round_rect(0, 0, 20, 20, 8.0, 0xFFFFFF, 255);
        assert_eq!(px[0] >> 24, 0, "the corner pixel is outside the arc");
        assert_eq!(px[10 * 20 + 10] >> 24, 255);
        assert_eq!(px[10 * 20] >> 24, 255, "the left edge's middle is inside");
        let mut px = vec![0u32; 4];
        let mut c = Canvas { px: &mut px, w: 2, h: 2 };
        c.round_rect(-5, -5, 100, 100, 0.0, 0x123456, 255);
        assert!(px.iter().all(|&p| p == 0xFF12_3456), "clipped to the canvas");
    }
}
