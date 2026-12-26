//! The SDL wrapper's decisions against a fake SDL function table (`sdl_hook`).
//!
//! The fake SDL functions keep their state per test thread, so tests stay independent.

use super::*;
use std::cell::RefCell;
use std::time::{Duration, Instant};

const XI_UP: u16 = 0x0001;
const XI_DOWN: u16 = 0x0002;
const XI_MENU: u16 = 0x0010;
const XI_LB: u16 = 0x0100;
const XI_A: u16 = 0x1000;

#[derive(Default)]
struct Fake {
    ids: Vec<u32>,
    buttons: u32,
    axes: [i16; 6],
    /// Every handle a real (fake) SDL function was given.
    handles: Vec<usize>,
    opened: Vec<u32>,
    closed: Vec<usize>,
    rumbles: Vec<(usize, u16, u16, u32)>,
    mallocs: Vec<usize>,
    frees: Vec<usize>,
    lists: Vec<usize>,
}

thread_local! {
    static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
}

fn fake<R>(f: impl FnOnce(&mut Fake) -> R) -> R {
    FAKE.with(|x| f(&mut x.borrow_mut()))
}

/// A fresh fake SDL listing these pads (a test thread may run several tests).
fn reset(ids: Vec<u32>) {
    fake(|f| *f = Fake { ids, ..Fake::default() });
}

/// A real pad's handle as the fake SDL opens it.
fn handle(id: u32) -> *mut c_void {
    (0x10_000 + id as usize * 0x100) as *mut c_void
}

unsafe extern "C" fn f_list(count: *mut c_int) -> *mut u32 {
    let ids = fake(|f| f.ids.clone());
    let mut v = ids.clone();
    v.push(0);
    let p = Box::leak(v.into_boxed_slice()).as_mut_ptr();
    fake(|f| f.lists.push(p as usize));
    if !count.is_null() {
        *count = ids.len() as c_int;
    }
    p
}

unsafe extern "C" fn f_open(id: u32) -> *mut c_void {
    fake(|f| f.opened.push(id));
    if id == 99 {
        core::ptr::null_mut()
    } else {
        handle(id)
    }
}

unsafe extern "C" fn f_close(gp: *mut c_void) {
    fake(|f| f.closed.push(gp as usize));
}

unsafe extern "C" fn f_connected(gp: *mut c_void) -> bool {
    fake(|f| f.handles.push(gp as usize));
    true
}

unsafe extern "C" fn f_name(gp: *mut c_void) -> *const c_char {
    fake(|f| f.handles.push(gp as usize));
    if gp == handle(5) {
        c"DualSense Wireless Controller".as_ptr()
    } else {
        c"Xbox Series X Controller".as_ptr()
    }
}

unsafe extern "C" fn f_button(gp: *mut c_void, b: c_int) -> bool {
    fake(|f| {
        f.handles.push(gp as usize);
        (0..32).contains(&b) && f.buttons & (1 << b) != 0
    })
}

unsafe extern "C" fn f_axis(gp: *mut c_void, a: c_int) -> i16 {
    fake(|f| {
        f.handles.push(gp as usize);
        usize::try_from(a).ok().and_then(|a| f.axes.get(a).copied()).unwrap_or(0)
    })
}

unsafe extern "C" fn f_rumble(gp: *mut c_void, low: u16, high: u16, ms: u32) -> bool {
    fake(|f| f.rumbles.push((gp as usize, low, high, ms)));
    true
}

unsafe extern "C" fn f_malloc(n: usize) -> *mut c_void {
    fake(|f| f.mallocs.push(n));
    Box::leak(vec![0xAAAA_AAAAu32; n / 4 + 1].into_boxed_slice()).as_mut_ptr().cast()
}

unsafe extern "C" fn f_free(p: *mut c_void) {
    fake(|f| f.frees.push(p as usize));
}

/// A wrapper bound to the whole fake table, except the functions in `skip`.
fn bound_except(skip: &[usize]) -> Wrap {
    let w = Wrap::new();
    let table: [(usize, usize); FNS] = [
        (LIST, f_list as ListFn as usize),
        (OPEN, f_open as OpenFn as usize),
        (CLOSE, f_close as CloseFn as usize),
        (CONNECTED, f_connected as ConnectedFn as usize),
        (NAME, f_name as NameFn as usize),
        (BUTTON, f_button as ButtonFn as usize),
        (AXIS, f_axis as AxisFn as usize),
        (RUMBLE, f_rumble as RumbleFn as usize),
        (MALLOC, f_malloc as MallocFn as usize),
        (FREE, f_free as FreeFn as usize),
    ];
    for (i, p) in table {
        if !skip.contains(&i) {
            w.set_real(i, p);
        }
    }
    w
}

fn bound() -> Wrap {
    bound_except(&[])
}

/// What `SDL_GetGamepads` gives through the wrapper: the ids (by the count), the pointer, and whether the array is
/// 0-terminated after them.
fn list(w: &Wrap) -> (Vec<u32>, usize, bool) {
    let mut n: c_int = -1;
    // SAFETY: room for the count.
    let p = unsafe { w.list(&mut n) };
    if p.is_null() {
        return (Vec::new(), 0, false);
    }
    let n = usize::try_from(n).expect("a count");
    // SAFETY: the wrapper's or the fake's array of `n` ids and a terminator.
    let ids = unsafe { std::slice::from_raw_parts(p, n + 1) };
    (ids[..n].to_vec(), p as usize, ids[n] == 0)
}

#[test]
fn an_absent_virtual_pad_leaves_sdl_untouched() {
    reset(vec![3, 7]);
    let w = bound();
    let (ids, p, terminated) = list(&w);
    assert_eq!(ids, vec![3, 7]);
    assert!(terminated);
    assert_eq!(Some(p), fake(|f| f.lists.last().copied()), "SDL's own array, as it gave it");
    assert!(fake(|f| f.mallocs.is_empty() && f.frees.is_empty()), "nothing allocated or freed");
    // SAFETY: the wrapper's open, as VODKA calls it.
    assert!(unsafe { w.open(VIRTUAL_ID) }.is_null(), "not presented: refused");
    assert!(!fake(|f| f.opened.contains(&VIRTUAL_ID)), "our id never reaches SDL");
    assert_eq!(w.events() & EV_LISTED, 0);
}

#[test]
fn a_present_virtual_pad_is_appended_to_sdls_list() {
    reset(vec![3, 7]);
    let w = bound();
    w.set_virtual(Some(PadOut::default()));
    let (ids, p, terminated) = list(&w);
    assert_eq!(ids, vec![3, 7, VIRTUAL_ID], "the real pads first, in SDL's order, then ours");
    assert!(terminated, "0-terminated, as SDL's");
    let original = fake(|f| f.lists[0]);
    assert_ne!(p, original, "a new array");
    assert_eq!(fake(|f| f.mallocs.clone()), vec![16], "from SDL_malloc: 2 ids + ours + the terminator");
    assert_eq!(fake(|f| f.frees.clone()), vec![original], "SDL's array freed with SDL_free (VODKA frees ours)");
    assert_ne!(w.events() & EV_LISTED, 0);
    // A null count (allowed by SDL): the terminated array still carries ours.
    // SAFETY: SDL_GetGamepads accepts a null count.
    let p = unsafe { w.list(core::ptr::null_mut()) };
    // SAFETY: the wrapper's terminated array of 3 ids.
    let got = unsafe { std::slice::from_raw_parts(p, 4) };
    assert_eq!(got, &[3, 7, VIRTUAL_ID, 0]);
}

#[test]
fn the_virtual_pad_is_served_by_the_wrapper_and_never_reaches_sdl() {
    reset(vec![3]);
    let w = bound();
    let pad = PadOut { buttons: XI_A | XI_LB | XI_UP | XI_MENU, lt: 255, rt: 128, lx: -32768, ly: 32767, rx: 1000, ry: -32768 };
    w.set_virtual(Some(pad));
    let _ = list(&w);
    // SAFETY: the wrapper's functions, as VODKA calls them; the handle is the one open gave.
    unsafe {
        let s = w.open(VIRTUAL_ID);
        assert!(!s.is_null(), "presented: opened");
        assert_ne!(s, handle(3));
        assert_ne!(w.events() & EV_OPENED, 0);
        assert!(w.connected(s));
        let name = CStr::from_ptr(w.name(s));
        assert_eq!(name, VIRTUAL_NAME);
        assert!(!is_playstation_name(name.to_bytes()), "never taken for a PlayStation pad (VODKA would stop its HID reader)");
        assert!(is_playstation_name(b"DualSense Wireless Controller") && is_playstation_name(b"PS4 Controller"));
        // Axes in SDL units: Y down-positive, triggers 0..32767.
        let axes: Vec<i16> = (0..6).map(|a| w.axis(s, a)).collect();
        assert_eq!(axes, vec![-32768, -32767, 1000, 32767, 32767, 16448]);
        assert_eq!(w.axis(s, 9), 0, "an axis SDL does not have");
        for (b, want) in [(0, true), (1, false), (6, true), (9, true), (11, true), (12, false), (5, false), (20, false)] {
            assert_eq!(w.button(s, b), want, "SDL button {b}");
        }
        // Masking is for the real pads only: ours keeps LX, the triggers and LB.
        w.set_mask(true, true, true);
        assert_eq!((w.axis(s, 0), w.axis(s, 4), w.button(s, 9)), (-32768, 32767, true));
        // Rumble for our pad: kept, swallowed.
        assert!(w.rumble(s, 1000, 2000, 2000, 0));
        assert_eq!(w.take_rumble(10), (1000, 2000));
        w.close(s);
        assert!(fake(|f| f.rumbles.is_empty() && f.closed.is_empty()), "nothing sent to SDL for our pad");
        assert!(!fake(|f| f.handles.contains(&(s as usize))), "the sentinel never reaches a real SDL function");
        // Taken away (out of the car): not connected, not listed, refused, neutral.
        let s = w.open(VIRTUAL_ID);
        w.set_virtual(None);
        assert!(!w.connected(s), "VODKA closes it at its next tick");
        assert_eq!(w.axis(s, 0), 0);
        assert!(!w.button(s, 0));
        assert_eq!(list(&w).0, vec![3]);
        assert!(w.open(VIRTUAL_ID).is_null());
    }
}

#[test]
fn real_pads_are_masked_while_driving_and_their_raw_values_kept() {
    reset(vec![3]);
    fake(|f| {
        f.axes = [12000, -5000, 300, 400, 30000, 20000];
        f.buttons = 1 << 0 | 1 << 9 | 1 << 12;
    });
    let w = bound();
    // SAFETY: the wrapper's functions, as VODKA calls them.
    unsafe {
        let gp = w.open(3);
        assert_eq!(gp, handle(3), "a real pad: SDL's handle");
        let axes = |w: &Wrap| (0..6).map(|a| w.axis(gp, a)).collect::<Vec<i16>>();
        assert_eq!(axes(&w), vec![12000, -5000, 300, 400, 30000, 20000], "no mask: as SDL reads it");
        assert!(w.button(gp, 9));
        // Masking asked but our pad not presented, then presented but not opened by VODKA: real pads untouched.
        w.set_mask(true, true, true);
        assert_eq!(axes(&w), vec![12000, -5000, 300, 400, 30000, 20000], "no wheel in the game: no mask");
        w.set_virtual(Some(PadOut::default()));
        assert_eq!(axes(&w), vec![12000, -5000, 300, 400, 30000, 20000], "presented, not opened yet: no mask");
        assert!(w.button(gp, 9));
        let s = w.open(VIRTUAL_ID);
        assert!(w.virtual_open());
        // Fake wheel: LX, the triggers and LB.
        w.set_mask(true, true, false);
        assert_eq!(axes(&w), vec![0, -5000, 300, 400, 0, 0], "driving: LX and the triggers read 0, the rest passes");
        assert!(!w.button(gp, 9), "fake wheel: LB (its clutch) reads 0");
        assert!(w.button(gp, 0) && w.button(gp, 12));
        // Real wheel: LX, LY and the triggers; LB kept.
        w.set_mask(true, false, true);
        assert_eq!(axes(&w), vec![0, 0, 300, 400, 0, 0], "real wheel: the whole left stick and the triggers read 0");
        assert!(w.button(gp, 9) && w.button(gp, 0), "LB kept unless the clutch is on it");
        w.set_mask(true, true, false);
        // The raw values are kept from before the mask.
        fake(|f| f.axes[0] = -7000);
        assert_eq!(w.axis(gp, 0), 0);
        let raw = w.real_pad().expect("a real pad open");
        assert_eq!(raw, PadOut { buttons: XI_A | XI_LB | XI_DOWN, lt: 233, rt: 156, lx: -7000, ly: 5000, rx: 300, ry: -400 });
        w.set_mask(false, false, false);
        assert_eq!(w.axis(gp, 0), -7000);
        // VODKA closing our pad (taken away, or its slot lost) ends the mask at once.
        w.set_mask(true, true, true);
        assert_eq!(w.axis(gp, 0), 0);
        w.close(s);
        assert!(!w.virtual_open());
        assert_eq!(w.axis(gp, 0), -7000, "our pad closed: real pads untouched");
        let s = w.open(VIRTUAL_ID);
        assert_eq!(w.axis(gp, 0), 0);
        w.set_virtual(None);
        assert!(!w.virtual_open() && w.axis(gp, 0) == -7000, "no longer presented: untouched");
        let _ = s;
        w.close(gp);
        assert_eq!(fake(|f| f.closed.clone()), vec![handle(3) as usize]);
        assert_eq!(w.real_pad(), None, "closed: no real pad");
        // A pad SDL names as a PlayStation one (SDL reading Sony pads): noted, masked like the others.
        assert_eq!(w.events() & EV_SONY_SDL, 0);
        let ds = w.open(5);
        let _ = w.name(ds);
        assert_ne!(w.events() & EV_SONY_SDL, 0);
    }
}

#[test]
fn rumble_is_captured_for_every_pad_and_the_strongest_running_one_wins() {
    reset(vec![3, 4]);
    let w = bound();
    w.set_virtual(Some(PadOut::default()));
    // SAFETY: the wrapper's functions, as VODKA calls them.
    unsafe {
        let a = w.open(3);
        let b = w.open(4);
        let s = w.open(VIRTUAL_ID);
        // VODKA (Auto) moving its rumble target from slot 1 to slot 0 in one tick: slot 0 gets the speeds, slot 1
        // 0/0 after it. The title's request is still running.
        assert!(w.rumble(a, 5000, 6000, 2000, 0));
        assert!(w.rumble(b, 0, 0, 0, 0));
        assert_eq!(w.take_rumble(1), (5000, 6000));
        assert_eq!(
            fake(|f| f.rumbles.clone()),
            vec![(a as usize, 5000, 6000, 2000), (b as usize, 0, 0, 0)],
            "real pads still rumble"
        );
        // Several running: the strongest of each motor.
        assert!(w.rumble(s, 9000, 100, 2000, 100));
        assert_eq!(w.take_rumble(200), (9000, 6000));
        // SDL's duration: ended when not sent again.
        assert_eq!(w.take_rumble(2050), (9000, 100));
        assert_eq!(w.take_rumble(2100), (0, 0));
        // A duration of 0 with speeds holds until changed (as SDL).
        assert!(w.rumble(b, 300, 400, 0, 3000));
        assert_eq!(w.take_rumble(1_000_000), (300, 400));
        assert!(w.rumble(b, 0, 0, 0, 3001));
        assert_eq!(w.take_rumble(3002), (0, 0));
        // A closed pad's rumble is dropped.
        assert!(w.rumble(a, 700, 700, 0, 4000));
        w.close(a);
        assert_eq!(w.take_rumble(4001), (0, 0));
    }
}

#[test]
fn unbound_or_partly_bound_wrappers_are_safe_and_never_list_our_pad() {
    let w = Wrap::new();
    w.set_virtual(Some(PadOut::default()));
    let gp = handle(3);
    // SAFETY: the wrapper's functions with nothing bound: none of them calls anything.
    unsafe {
        let mut n: c_int = 5;
        assert!(w.list(&mut n).is_null());
        assert_eq!(n, 0);
        assert!(w.open(3).is_null() && w.open(VIRTUAL_ID).is_null());
        assert!(!w.connected(gp) && !w.button(gp, 0) && !w.rumble(gp, 1, 1, 1, 0));
        assert!(w.name(gp).is_null());
        assert_eq!(w.axis(gp, 0), 0);
        w.close(gp);
    }
    // Everything but the axes wrapped: our pad would reach SDL's real axis function, so it is never listed.
    reset(vec![3]);
    let w = bound_except(&[AXIS]);
    w.set_virtual(Some(PadOut::default()));
    assert_eq!(list(&w).0, vec![3]);
    // SAFETY: the wrapper's open.
    assert!(unsafe { w.open(VIRTUAL_ID) }.is_null());
    // No SDL_malloc: SDL's list as it is, said once.
    let w = bound_except(&[MALLOC]);
    w.set_virtual(Some(PadOut::default()));
    assert_eq!(list(&w).0, vec![3]);
    assert_ne!(w.events() & EV_NO_ALLOC, 0);
}

#[test]
fn an_sdl_id_equal_to_ours_is_left_to_sdl() {
    reset(vec![VIRTUAL_ID]);
    let w = bound();
    w.set_virtual(Some(PadOut::default()));
    let (ids, p, _) = list(&w);
    assert_eq!(ids, vec![VIRTUAL_ID]);
    assert_eq!(Some(p), fake(|f| f.lists.last().copied()), "SDL's array untouched");
    assert_ne!(w.events() & EV_COLLISION, 0);
    // SAFETY: the wrapper's open.
    let gp = unsafe { w.open(VIRTUAL_ID) };
    assert_eq!(gp, handle(VIRTUAL_ID), "SDL's own pad of that id");
}

#[test]
fn only_the_sdl_functions_used_by_vodka_are_wrapped() {
    for (i, name) in WRAPPED.iter().enumerate() {
        assert_eq!(wrapped_index(name.as_bytes()), Some(i));
    }
    for name in ["SDL_UpdateGamepads", "SDL_free", "SDL_malloc", "SDL_GetGamepadAxisX", "SDL_GetGamepad", "GetGamepads", ""] {
        assert_eq!(wrapped_index(name.as_bytes()), None, "{name}");
    }
    assert_eq!(WRAPPED.len(), 8);
    assert!(WRAPPED.contains(&"SDL_RumbleGamepad") && WRAPPED.contains(&"SDL_GetGamepads"));
}

#[test]
fn sdl3_module_is_recognised_by_its_file_name() {
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    assert!(is_sdl3_path(&w(r"C:\Users\x\AppData\Local\VODKA\SDL3.dll")));
    assert!(is_sdl3_path(&w(r"D:\games\sdl3.DLL")));
    assert!(is_sdl3_path(&w("SDL3.dll")));
    assert!(!is_sdl3_path(&w(r"C:\VODKA\SDL2.dll")));
    assert!(!is_sdl3_path(&w(r"C:\VODKA\notSDL3.dll")));
    assert!(!is_sdl3_path(&w(r"C:\SDL3.dll\vodka.exe")));
    assert!(!is_sdl3_path(&[]));
}

#[test]
fn sdl_units_round_trip_to_the_pad() {
    for v in 0..=255u8 {
        assert_eq!(trigger_from_sdl(trigger_to_sdl(v)), v, "trigger {v}");
    }
    assert_eq!((trigger_to_sdl(0), trigger_to_sdl(255)), (0, 32767));
    assert_eq!(trigger_from_sdl(-5), 0);
    let pad = PadOut { buttons: 0xF3FF, lt: 17, rt: 250, lx: -32768, ly: -32767, rx: 32767, ry: 123 };
    let st = XInputState { buttons: pad.buttons, lt: pad.lt, rt: pad.rt, lx: pad.lx, ly: pad.ly, rx: pad.rx, ry: pad.ry, packet: 0 };
    let buttons = (0..32).filter(|&b| virtual_button(pad.buttons, b)).fold(0u32, |m, b| m | 1 << b);
    let axes: [i16; 6] = std::array::from_fn(|a| virtual_axis(&st, a as c_int));
    assert_eq!(pad_from_raw(buttons, axes), pad, "what our pad says in SDL units reads back as the pad");
}

#[test]
fn vodkas_playstation_settings_are_read_as_vodka_reads_them() {
    assert!(dualsense_native(Some("native")) && dualsense_native(Some(" Native ")));
    assert!(!dualsense_native(None) && !dualsense_native(Some("auto")) && !dualsense_native(Some("1")));
    // Auto (unset) and Both leave Sony pads to the HID reader unless LARP_DS_SDL=1; Native always; Off never.
    assert!(ps_pads_to_hid(None, None));
    assert!(!ps_pads_to_hid(None, Some("1")));
    assert!(ps_pads_to_hid(Some("1"), Some("0")));
    assert!(!ps_pads_to_hid(Some("1"), Some(" 1 ")));
    assert!(ps_pads_to_hid(Some("native"), Some("1")));
    assert!(!ps_pads_to_hid(Some("off"), None) && !ps_pads_to_hid(Some("0"), None));
    assert!(ps_pads_to_hid(Some("whatever"), None), "anything else is Auto");
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

#[test]
fn health_says_sdl_once_and_tracks_liveness() {
    let t0 = Instant::now();
    let mut h = Health::default();
    assert_eq!(h.update(0, 0, ms(t0, 0), true, true), None);
    assert!(!h.live());
    assert_eq!(h.update(3, 4, ms(t0, 1000), true, true), Some(HealthNews::Sdl(3)));
    assert!(h.live());
    assert_eq!(h.update(900, 4, ms(t0, 1500), true, true), None, "told once");
    assert!(h.live());
    // The counter stops (VODKA's SDL thread gone): not live after a second.
    assert_eq!(h.update(900, 4, ms(t0, 2400), true, true), None);
    assert!(h.live());
    assert_eq!(h.update(900, 4, ms(t0, 2600), true, true), None);
    assert!(!h.live());
}

#[test]
fn health_says_xinput_only_after_10_s_of_xinput_polling_with_nothing_through_sdl() {
    let t0 = Instant::now();
    let mut h = Health::default();
    // VODKA's startup XInputGetState probe (a few calls) is not polling.
    assert_eq!(h.update(0, 4, ms(t0, 0), true, true), None);
    assert_eq!(h.update(0, 4, ms(t0, 20_000), true, true), None);
    // Polling from 21 s (every 8 ms per pad).
    assert_eq!(h.update(0, 20, ms(t0, 21_000), true, true), None);
    assert_eq!(h.update(0, 1200, ms(t0, 30_000), true, true), None, "not 10 s yet");
    assert_eq!(h.update(0, 1400, ms(t0, 31_000), true, true), Some(HealthNews::XinputOnly));
    assert_eq!(h.update(0, 1600, ms(t0, 32_000), true, true), None, "told once");
    assert!(!h.live());
    // SDL calls later after all: told then.
    assert_eq!(h.update(7, 1700, ms(t0, 33_000), true, true), Some(HealthNews::Sdl(7)));
}

#[test]
fn health_with_sdl_only_says_no_sdl_after_30_focused_seconds() {
    let t0 = Instant::now();
    let mut h = Health::default();
    assert_eq!(h.update(0, 0, ms(t0, 0), false, false), None);
    assert_eq!(h.update(0, 0, ms(t0, 60_000), false, false), None, "unfocused time does not count");
    for s in 1..30 {
        assert_eq!(h.update(0, 0, ms(t0, 60_000 + s * 1000), true, false), None);
    }
    assert_eq!(h.update(0, 0, ms(t0, 90_000), true, false), Some(HealthNews::NoSdl));
    assert_eq!(h.update(0, 0, ms(t0, 120_000), true, false), None, "told once");
}

#[test]
fn the_menu_mask_releases_its_buttons_on_real_pads_even_with_no_wheel_presented() {
    reset(vec![3]);
    // A (0), B (1), View (4), Menu (6), LB (9), d-pad up (11).
    fake(|f| f.buttons = 1 << 0 | 1 << 1 | 1 << 4 | 1 << 6 | 1 << 9 | 1 << 11);
    let w = bound();
    // SAFETY: the wrapper's functions, as VODKA calls them.
    unsafe {
        let gp = w.open(3);
        let held = |w: &Wrap| (0..15).filter(|&b| w.button(gp, b)).collect::<Vec<c_int>>();
        assert_eq!(held(&w), vec![0, 1, 4, 6, 9, 11], "no menu: as SDL reads it");
        assert_eq!(w.real_buttons(), XI_A | 0x2000 | 0x0020 | XI_MENU | XI_LB | XI_UP);
        w.set_menu_mask(wheel_core::menu::NAV_BUTTONS);
        assert!(!w.virtual_open(), "no wheel presented");
        assert_eq!(held(&w), vec![9], "menu open: only LB reaches the game");
        assert_eq!(w.real_buttons(), XI_A | 0x2000 | 0x0020 | XI_MENU | XI_LB | XI_UP, "the menu still reads them raw");
        w.set_menu_mask(0x0020 | XI_MENU);
        assert_eq!(held(&w), vec![0, 1, 9, 11], "the pad combo under way: View and Menu only");
        w.set_menu_mask(0);
        assert_eq!(held(&w), vec![0, 1, 4, 6, 9, 11]);
    }
}

#[test]
fn real_pads_are_never_masked_while_our_pad_cannot_be_in_the_game() {
    // No SDL_malloc (never listed), a partial bind, an SDL id equal to ours: masking asked, real pads untouched.
    for (skip, ids) in [(&[MALLOC][..], vec![3]), (&[RUMBLE][..], vec![3]), (&[][..], vec![3, VIRTUAL_ID])] {
        reset(ids.clone());
        fake(|f| f.axes = [12000, -5000, 0, 0, 30000, 20000]);
        let w = bound_except(skip);
        w.set_virtual(Some(PadOut::default()));
        w.set_mask(true, true, true);
        let listed = list(&w).0;
        assert!(!listed.contains(&VIRTUAL_ID) || ids.contains(&VIRTUAL_ID), "{skip:?}: not listed");
        // SAFETY: the wrapper's functions, as VODKA calls them (it only opens what it was given in the list).
        unsafe {
            let gp = w.open(3);
            assert!(!w.virtual_open(), "{skip:?}");
            assert_eq!(w.axis(gp, 0), 12000, "{skip:?}: LX untouched");
            assert_eq!(w.axis(gp, 1), -5000, "{skip:?}: LY untouched");
            assert_eq!(w.axis(gp, 4), 30000, "{skip:?}: LT untouched");
        }
    }
}

#[test]
fn health_in_auto_says_too_late_after_30_focused_seconds_with_no_sdl_and_no_xinput_calls() {
    let t0 = Instant::now();
    let mut h = Health::default();
    assert_eq!(h.update(0, 0, ms(t0, 0), false, true), None);
    assert_eq!(h.update(0, 0, ms(t0, 60_000), false, true), None, "unfocused time does not count");
    for s in 1..30 {
        assert_eq!(h.update(0, 0, ms(t0, 60_000 + s * 1000), true, true), None);
    }
    assert_eq!(h.update(0, 0, ms(t0, 90_000), true, true), Some(HealthNews::TooLate));
    assert_eq!(h.update(0, 0, ms(t0, 120_000), true, true), None, "told once");
}

#[test]
fn health_in_auto_stays_quiet_when_xinput_is_called_or_sdl_is_used() {
    let t0 = Instant::now();
    let mut h = Health::default();
    assert_eq!(h.update(0, 3, ms(t0, 0), true, true), None);
    assert_eq!(h.update(0, 3, ms(t0, 40_000), true, true), None, "XInput calls seen: not too late");
    let mut h = Health::default();
    assert_eq!(h.update(2, 0, ms(t0, 0), true, true), Some(HealthNews::Sdl(2)));
    assert_eq!(h.update(2, 0, ms(t0, 40_000), true, true), None);
}

unsafe extern "system" fn f_gpa(_module: HMODULE, name: *const u8) -> usize {
    // SAFETY: the terminated names `wrap_export` asks for.
    match unsafe { CStr::from_ptr(name.cast()) }.to_bytes() {
        b"SDL_malloc" => f_malloc as MallocFn as usize,
        b"SDL_free" => f_free as FreeFn as usize,
        _ => 0,
    }
}

/// Issue #35: another mod's `dxgi.dll` hooked GetProcAddress first and answered SDL_GetGamepadButton / Axis with its own
/// functions. Those two were left unwrapped, so the wheel was never presented and its pedals never reached the game.
#[test]
fn functions_another_mod_answers_for_are_wrapped_too() {
    // An "SDL3.dll" at an address no module has: every function below is then inside another module.
    let sdl = 0x5D3_0000usize;
    SDL_MODULE.store(sdl, Relaxed);
    let real: [usize; 8] = [
        f_list as ListFn as usize,
        f_open as OpenFn as usize,
        f_close as CloseFn as usize,
        f_connected as ConnectedFn as usize,
        f_name as NameFn as usize,
        f_button as ButtonFn as usize,
        f_axis as AxisFn as usize,
        f_rumble as RumbleFn as usize,
    ];
    for (i, (name, f)) in WRAPPED.iter().zip(real).enumerate() {
        let c = std::ffi::CString::new(*name).unwrap();
        // SAFETY: a terminated name and a fake GetProcAddress of the right type.
        let got = unsafe { wrap_export(sdl as HMODULE, c.as_ptr().cast(), f, f_gpa as GpaFn as usize) };
        assert_eq!(got, wrapper(i), "{name}: VODKA gets our wrapper");
        assert_eq!(WRAP.f(i), f, "{name}: which calls the other mod's");
    }
    let s = bound_summary();
    assert!(s.starts_with("8 of 8 SDL functions wrapped"), "{s}");
    assert!(s.contains("another mod's, wrapped around it: SDL_GetGamepads, "), "said in the log: {s}");
    assert!(!s.contains("not presented") && !s.contains("not found"), "the wheel can be presented: {s}");
}

/// Issue #38: LarpMoreBetter gives the title each pad slot as a device of its own; with a real pad in slot 0 the wheel
/// was in slot 1 and slot 0 was only muted.
#[test]
fn where_pads_are_not_merged_the_real_pads_read_as_the_wheel_too() {
    reset(vec![3]);
    // B held, left stick, right stick, the right trigger half way.
    fake(|f| (f.buttons, f.axes) = (1 << 1, [12000, -5000, 700, -800, 0, 16000]));
    let w = bound();
    let wheel = PadOut { buttons: XI_A, lt: 0, rt: 255, lx: -9000, ..PadOut::default() };
    // SAFETY: the wrapper's functions, as VODKA calls them.
    unsafe {
        let gp = w.open(3);
        let read = |w: &Wrap| (std::array::from_fn::<i16, 6, _>(|a| w.axis(gp, a as c_int)), w.button(gp, 0), w.button(gp, 1));
        w.set_overlay(true);
        w.set_virtual(Some(wheel));
        w.set_mask(true, false, true);
        assert_eq!(read(&w), ([12000, -5000, 700, -800, 0, 16000], false, true), "our pad not open yet: untouched");
        w.open(VIRTUAL_ID);
        assert_eq!(read(&w), ([-9000, 0, 700, -800, 0, 32767], true, true), "the wheel's steering, pedals and buttons");
        assert_eq!(w.real_pad().map(|p| (p.lx, p.rt)), Some((12000, trigger_from_sdl(16000))), "still known raw");
        // pad_mute = 0: the pad's own values count when pushed further.
        w.set_mask(false, false, false);
        assert_eq!(read(&w).0, [12000, -5000, 700, -800, 0, 32767]);
        w.set_virtual(Some(PadOut { rt: 0, ..wheel }));
        assert_eq!(read(&w).0[5], 16000, "pedals merged into the pad reach the game");
        // VODKA itself: muted, as before.
        w.set_overlay(false);
        w.set_mask(true, false, true);
        assert_eq!(read(&w), ([0, 0, 700, -800, 0, 0], false, true));
        // Out of the car: untouched.
        w.set_overlay(true);
        w.set_virtual(None);
        assert_eq!(read(&w), ([12000, -5000, 700, -800, 0, 16000], false, true));
    }
}

#[test]
fn only_vodka_is_known_to_merge_the_pads() {
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    assert!(!separate_pads(&w(r"E:\vodka\VODKA.exe")) && !separate_pads(&[]));
    assert!(separate_pads(&w(r"C:\LarpMoreBetter\bin\larp.exe")) && separate_pads(&w(r"C:\vodka.exe\larp.exe")));
}
