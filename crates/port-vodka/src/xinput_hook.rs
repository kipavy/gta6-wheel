//! XInput import hooks on `vodka.exe`: a virtual pad slot, a hidden slot, rumble capture.
//!
//! The hooks chain to whatever the import slots held when patched (the system DLL, or Kerosene's
//! `xinput1_4.dll` proxy). A module re-patching a slot after us (Kerosene/ViceHook, which does not chain through
//! ours) is put back behind our hook, at most 5 times per slot ([`Hook`]). A call counter on `XInputGetState`
//! then says, once, whether our hook is still called.

use std::cell::Cell;
use std::thread::LocalKey;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use wheel_core::log;
use wheel_core::types::PadOut;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

use crate::iat;

const ERROR_SUCCESS: u32 = 0;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
const SLOTS: u32 = 4;
/// "No slot" in the slot atomics.
const NONE: u32 = u32::MAX;
/// No `XInputGetState` call through our hook for this long (game window focused) after a re-patch = the other
/// hook does not chain through ours.
const STALL: Duration = Duration::from_secs(4);

/// `XINPUT_STATE` (C layout: every field is part of it, read or not).
#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, Default)]
pub struct XInputState {
    pub packet: u32,
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// `XINPUT_VIBRATION`.
#[repr(C)]
struct Vibration {
    left: u16,
    right: u16,
}

type GetFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type SetFn = unsafe extern "system" fn(u32, *mut Vibration) -> u32;

/// The `XInputGetState` / `XInputSetState` import slots and what our hooks chain to.
static GET: Hook = Hook::new(&GET_DEPTH);
static SET: Hook = Hook::new(&SET_DEPTH);
/// Re-patches of one slot after another module took it, per session.
pub(crate) const MAX_REPATCH: usize = 5;
/// Calls into our `XInputGetState` hook.
static GET_CALLS: AtomicU64 = AtomicU64::new(0);
/// Whether the hook still chains after a re-patch (runtime thread only).
static CHAIN: Mutex<ChainWatch> = Mutex::new(ChainWatch::new());
static VIRTUAL: AtomicU32 = AtomicU32::new(NONE);
static HIDDEN: AtomicU32 = AtomicU32::new(NONE);
/// The slot the fake wheel reads: never used for the virtual pad.
static RESERVED: AtomicU32 = AtomicU32::new(NONE);
static HIDE_REFUSED_LOGGED: AtomicBool = AtomicBool::new(false);
/// The virtual pad ([`PadCell`]).
static PAD: PadCell = PadCell::new();
/// Motor speeds the game last sent to the virtual slot: left << 16 | right.
static RUMBLE: AtomicU32 = AtomicU32::new(0);
/// Packet counter for [`set_virtual`] (runtime thread only).
static PACKET: Mutex<Packet> = Mutex::new(Packet { last: None, n: 0 });

const PRESENT: u64 = 1 << 63;

/// First slot the original reports empty, never `reserved` (the fake wheel's pad slot, counted as occupied).
pub(crate) fn pick_virtual(connected: [bool; 4], reserved: Option<u32>) -> Option<u32> {
    (0..SLOTS).find(|&i| !connected[i as usize] && Some(i) != reserved)
}

/// The virtual slot after a re-check: kept while still empty and not reserved, else the first free one.
pub(crate) fn next_virtual(current: Option<u32>, connected: [bool; 4], reserved: Option<u32>) -> Option<u32> {
    match current {
        Some(c) if c < SLOTS && !connected[c as usize] && Some(c) != reserved => Some(c),
        _ => pick_virtual(connected, reserved),
    }
}

/// `dwPacketNumber` for the virtual pad: changes only when the reported state changes.
#[derive(Default)]
pub(crate) struct Packet {
    last: Option<PadOut>,
    n: u32,
}

impl Packet {
    pub(crate) fn next(&mut self, pad: PadOut) -> u32 {
        if self.last != Some(pad) {
            self.last = Some(pad);
            self.n = self.n.wrapping_add(1);
        }
        self.n
    }
}

/// One hooked import slot: the slot, and the functions our hook chains to.
///
/// When another module re-patches the slot (Kerosene/ViceHook did, without chaining through ours), the 2 s
/// check stores what the slot now holds as our new original and puts our hook back on top: game → ours →
/// theirs → … → the real function. At most [`MAX_REPATCH`] times per slot, then the slot is left to them.
///
/// The originals of every level are kept: a module that chains to what it found in the slot (ours) calls back
/// into our hook from inside it; that nested call (counted per thread, [`enter`]) goes to the original of the
/// level below, so the chain never loops.
pub(crate) struct Hook {
    /// How deep this thread is in this hook (or, for `XInputGetState`, in [`real_state`]): one counter per hook,
    /// so a `XInputSetState` call made inside a chained `XInputGetState` is not taken for a nested call.
    depth: &'static LocalKey<Cell<usize>>,
    /// The import slot's address (0: not hooked).
    slot: AtomicUsize,
    /// `origs[0]` what the slot held when first patched, `origs[n]` what it held at the n-th re-patch.
    origs: [AtomicUsize; MAX_REPATCH + 1],
    /// The current level (index into `origs`).
    level: AtomicUsize,
    /// Re-patches tried.
    attempts: AtomicUsize,
    /// The slot was found taken at least once (starts the chain watch).
    stolen: AtomicBool,
    /// Gave up after [`MAX_REPATCH`] (logged once).
    gave_up: AtomicBool,
}

/// What a check of a hooked slot did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Steal {
    /// Not hooked, or still ours.
    Ours,
    /// Taken by another module (now holding `target`): our hook is back on top, chaining to `target`; re-patch
    /// `n` of [`MAX_REPATCH`].
    Repatched { n: usize, target: usize },
    /// Taken, and putting our hook back failed.
    Failed(String),
    /// Taken again after [`MAX_REPATCH`] re-patches (now holding the value): left to the other module.
    GaveUp(usize),
    /// Still taken, already given up.
    GivenUp,
}

impl Hook {
    pub(crate) const fn new(depth: &'static LocalKey<Cell<usize>>) -> Self {
        Hook {
            depth,
            slot: AtomicUsize::new(0),
            origs: [const { AtomicUsize::new(0) }; MAX_REPATCH + 1],
            level: AtomicUsize::new(0),
            attempts: AtomicUsize::new(0),
            stolen: AtomicBool::new(false),
            gave_up: AtomicBool::new(false),
        }
    }

    /// The original for a call `depth` levels deep in our own hook on this thread (0: the outermost call).
    pub(crate) fn orig(&self, depth: usize) -> usize {
        let level = self.level.load(SeqCst).min(MAX_REPATCH);
        self.origs[level.saturating_sub(depth)].load(SeqCst)
    }

    /// Patches `slot` to `ours` (saving what it held as the first original); returns that original.
    pub(crate) fn install(&self, slot: usize, ours: usize) -> Result<usize, String> {
        let prev = iat::patch_slot(slot, ours, &|p| self.origs[0].store(p, SeqCst))?;
        self.slot.store(slot, SeqCst);
        Ok(prev)
    }

    /// The 2 s check: whether the slot still holds `ours`, re-patching it if not.
    pub(crate) fn check(&self, ours: usize) -> Steal {
        let slot = self.slot.load(SeqCst);
        if slot == 0 {
            return Steal::Ours;
        }
        let now = iat::read(slot);
        if now == ours {
            return Steal::Ours;
        }
        self.stolen.store(true, SeqCst);
        if self.attempts.load(SeqCst) >= MAX_REPATCH {
            return if self.gave_up.swap(true, SeqCst) { Steal::GivenUp } else { Steal::GaveUp(now) };
        }
        let n = self.attempts.fetch_add(1, SeqCst) + 1;
        // The new original is stored (and the level raised) before the swap: the first call through our hook
        // already chains to it.
        match iat::patch_slot(slot, ours, &|p| {
            self.origs[n].store(p, SeqCst);
            self.level.store(n, SeqCst);
        }) {
            // Put back by someone else between the read and the swap: nothing was patched or saved.
            Ok(target) if target == ours => {
                self.attempts.fetch_sub(1, SeqCst);
                Steal::Ours
            }
            Ok(target) => Steal::Repatched { n, target },
            Err(e) => Steal::Failed(e),
        }
    }

    fn stolen(&self) -> bool {
        self.stolen.load(SeqCst)
    }

    /// Enters this hook on this thread: the depth before (0: the outermost call).
    fn enter(&self) -> usize {
        self.depth
            .try_with(|d| {
                let v = d.get();
                d.set(v.saturating_add(1));
                v
            })
            .unwrap_or(MAX_DEPTH)
    }

    fn leave(&self) {
        let _ = self.depth.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

thread_local! {
    static GET_DEPTH: Cell<usize> = const { Cell::new(0) };
    static SET_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Calls deeper than this in our own hooks are refused (a chain that loops anyway).
const MAX_DEPTH: usize = MAX_REPATCH + 2;

/// Calls into our `XInputGetState` hook so far (the game polling through it).
pub fn get_calls() -> u64 {
    GET_CALLS.load(Relaxed)
}

/// What the call counter says about the game's polling, each told once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallNews {
    /// The game polls through our hook: the calls counted 2 s after the first one was seen.
    Started(u64),
    /// No call at all after 30 s of focused game window.
    NoCalls,
}

/// Watches [`get_calls`] from the runtime thread.
#[derive(Default)]
pub(crate) struct CallWatch {
    first: Option<Instant>,
    last: Option<Instant>,
    focused_idle: Duration,
    started_told: bool,
    none_told: bool,
}

const STARTED_AFTER: Duration = Duration::from_secs(2);
const NO_CALLS_AFTER: Duration = Duration::from_secs(30);

impl CallWatch {
    pub(crate) fn update(&mut self, calls: u64, now: Instant, focused: bool) -> Option<CallNews> {
        let dt = self.last.map_or(Duration::ZERO, |l| now.saturating_duration_since(l));
        self.last = Some(now);
        if calls > 0 {
            let first = *self.first.get_or_insert(now);
            if !self.started_told && now.saturating_duration_since(first) >= STARTED_AFTER {
                self.started_told = true;
                return Some(CallNews::Started(calls));
            }
            return None;
        }
        if focused {
            self.focused_idle += dt;
        }
        if !self.none_told && self.focused_idle >= NO_CALLS_AFTER {
            self.none_told = true;
            return Some(CallNews::NoCalls);
        }
        None
    }
}

/// What the call counter says about a hook that re-patched our import slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chain {
    /// Calls kept reaching our hook for `STALL` after the re-patch.
    StillChained,
    /// No call reached our hook for `STALL` while the game window was focused.
    NotCalled,
}

/// Watches the `XInputGetState` call counter after a re-patch. Each verdict is given at most once.
pub(crate) struct ChainWatch {
    /// When the re-patch was seen, the counter then, when it last advanced.
    start: Option<Instant>,
    last: u64,
    quiet_since: Option<Instant>,
    chained_told: bool,
    stalled_told: bool,
}

impl ChainWatch {
    pub(crate) const fn new() -> Self {
        ChainWatch { start: None, last: 0, quiet_since: None, chained_told: false, stalled_told: false }
    }

    /// One check: `calls` = counter now, `focused` = the game window exists and is focused (an unfocused game
    /// may stop polling, which says nothing about the chain).
    pub(crate) fn update(&mut self, calls: u64, now: Instant, focused: bool) -> Option<Chain> {
        let Some(start) = self.start else {
            self.start = Some(now);
            self.last = calls;
            self.quiet_since = Some(now);
            return None;
        };
        if calls != self.last {
            self.last = calls;
            self.quiet_since = Some(now);
            if !self.chained_told && now.saturating_duration_since(start) >= STALL {
                self.chained_told = true;
                return Some(Chain::StillChained);
            }
            return None;
        }
        if !focused {
            self.quiet_since = Some(now);
            return None;
        }
        let quiet = self.quiet_since.map_or(Duration::ZERO, |q| now.saturating_duration_since(q));
        if !self.stalled_told && quiet >= STALL {
            self.stalled_told = true;
            return Some(Chain::NotCalled);
        }
        None
    }
}

/// Packs a connected pad and a 15-bit packet number into one atomic word.
fn pack(pad: PadOut, packet: u32) -> u64 {
    PRESENT
        | (u64::from(packet & 0x7fff) << 48)
        | (u64::from(pad.lx as u16) << 32)
        | (u64::from(pad.rt) << 24)
        | (u64::from(pad.lt) << 16)
        | u64::from(pad.buttons)
}

fn unpack(v: u64) -> XInputState {
    XInputState {
        packet: ((v >> 48) & 0x7fff) as u32,
        buttons: v as u16,
        lt: (v >> 16) as u8,
        rt: (v >> 24) as u8,
        lx: (v >> 32) as u16 as i16,
        ..XInputState::default()
    }
}

/// LY, RX, RY and the 15-bit packet number they go with, in the second word.
fn pack_b(pad: PadOut, packet: u32) -> u64 {
    (u64::from(packet & 0x7fff) << 48) | (u64::from(pad.ly as u16) << 32) | (u64::from(pad.rx as u16) << 16) | u64::from(pad.ry as u16)
}

/// The virtual pad, written by the runtime thread and read by the game's: two atomic words, the second (LY, RX,
/// RY, [`pack_b`]) written first, then the first ([`pack`]: present bit, packet, buttons, triggers, LX). Both
/// carry the packet number: a reader that sees them disagree (it read between the two stores) reads again.
pub(crate) struct PadCell {
    a: AtomicU64,
    b: AtomicU64,
}

impl PadCell {
    pub(crate) const fn new() -> Self {
        PadCell { a: AtomicU64::new(0), b: AtomicU64::new(0) }
    }

    pub(crate) fn store(&self, pad: Option<PadOut>, packet: u32) {
        match pad {
            Some(p) => {
                self.b.store(pack_b(p, packet), SeqCst);
                self.a.store(pack(p, packet), SeqCst);
            }
            None => self.a.store(0, SeqCst),
        }
    }

    /// The pad (`None`: not connected).
    pub(crate) fn load(&self) -> Option<XInputState> {
        let mut a = self.a.load(SeqCst);
        let mut b = self.b.load(SeqCst);
        // A torn read (between the two stores, 4 ms apart at most): read again, a few times at most (never spin).
        for _ in 0..3 {
            if (a >> 48) & 0x7fff == (b >> 48) & 0x7fff {
                break;
            }
            a = self.a.load(SeqCst);
            b = self.b.load(SeqCst);
        }
        if a & PRESENT == 0 {
            return None;
        }
        let mut st = unpack(a);
        st.ly = (b >> 32) as u16 as i16;
        st.rx = (b >> 16) as u16 as i16;
        st.ry = b as u16 as i16;
        Some(st)
    }

    pub(crate) fn present(&self) -> bool {
        self.a.load(Relaxed) & PRESENT != 0
    }
}

fn slot_atomic(a: &AtomicU32) -> Option<u32> {
    let v = a.load(Relaxed);
    (v < SLOTS).then_some(v)
}

/// The original `XInputGetState` for `slot` (bypassing our hook): `None` when not connected or not hooked.
pub fn real_state(slot: u32) -> Option<XInputState> {
    // Counted as a call into our hook: a chained module calling back into ours goes on down the chain.
    let depth = GET.enter();
    let f = if depth < MAX_DEPTH { GET.orig(depth) } else { 0 };
    let r = if f == 0 {
        None
    } else {
        let mut st = XInputState::default();
        // SAFETY: `f` is a pointer an import slot held before our patch (the real function or the module that
        // re-patched the slot): an `XInputGetState` with this ABI; `st` is a valid XINPUT_STATE.
        let r = unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, &mut st) };
        (r == ERROR_SUCCESS).then_some(st)
    };
    GET.leave();
    r
}

unsafe extern "system" fn get_state(slot: u32, out: *mut XInputState) -> u32 {
    let depth = GET.enter();
    let r = if depth == 0 {
        // SAFETY: the caller's arguments, as XInputGetState gets them.
        unsafe { get_state_outer(slot, out) }
    } else if depth < MAX_DEPTH {
        // Called back by a module that chains to what it found in the slot (our hook): on down the chain.
        match GET.orig(depth) {
            0 => ERROR_DEVICE_NOT_CONNECTED,
            // SAFETY: a saved original `XInputGetState`; arguments passed through unchanged.
            f => unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, out) },
        }
    } else {
        ERROR_DEVICE_NOT_CONNECTED
    };
    GET.leave();
    r
}

/// # Safety
/// As `XInputGetState`: `out` null or a writable XINPUT_STATE.
unsafe fn get_state_outer(slot: u32, out: *mut XInputState) -> u32 {
    GET_CALLS.fetch_add(1, Relaxed);
    if slot_atomic(&HIDDEN) == Some(slot) {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    if slot_atomic(&VIRTUAL) == Some(slot) {
        let Some(st) = PAD.load() else {
            return ERROR_DEVICE_NOT_CONNECTED;
        };
        if out.is_null() {
            return ERROR_BAD_ARGUMENTS;
        }
        // SAFETY: the caller passes a writable XINPUT_STATE (checked non-null), as XInputGetState requires.
        unsafe { out.write_unaligned(st) };
        return ERROR_SUCCESS;
    }
    match GET.orig(0) {
        0 => ERROR_DEVICE_NOT_CONNECTED,
        // SAFETY: the saved original `XInputGetState`; arguments passed through unchanged.
        f => unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, out) },
    }
}

unsafe extern "system" fn set_state(slot: u32, vib: *mut Vibration) -> u32 {
    let depth = SET.enter();
    let r = if depth == 0 {
        // SAFETY: the caller's arguments, as XInputSetState gets them.
        unsafe { set_state_outer(slot, vib) }
    } else if depth < MAX_DEPTH {
        match SET.orig(depth) {
            0 => ERROR_DEVICE_NOT_CONNECTED,
            // SAFETY: a saved original `XInputSetState`; arguments passed through unchanged.
            f => unsafe { core::mem::transmute::<usize, SetFn>(f)(slot, vib) },
        }
    } else {
        ERROR_DEVICE_NOT_CONNECTED
    };
    SET.leave();
    r
}

/// # Safety
/// As `XInputSetState`: `vib` null or a readable XINPUT_VIBRATION.
unsafe fn set_state_outer(slot: u32, vib: *mut Vibration) -> u32 {
    if slot_atomic(&VIRTUAL) == Some(slot) {
        if !PAD.present() {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        if vib.is_null() {
            return ERROR_BAD_ARGUMENTS;
        }
        // SAFETY: the caller passes a readable XINPUT_VIBRATION (checked non-null).
        let v = unsafe { vib.read_unaligned() };
        RUMBLE.store((u32::from(v.left) << 16) | u32::from(v.right), Relaxed);
        return ERROR_SUCCESS;
    }
    match SET.orig(0) {
        0 => ERROR_DEVICE_NOT_CONNECTED,
        // SAFETY: the saved original `XInputSetState`; arguments passed through unchanged.
        f => unsafe { core::mem::transmute::<usize, SetFn>(f)(slot, vib) },
    }
}

fn connected() -> [bool; 4] {
    let mut c = [false; 4];
    for (i, slot) in c.iter_mut().enumerate() {
        *slot = real_state(i as u32).is_some();
    }
    c
}

fn set_virtual_slot(slot: Option<u32>) {
    let prev = slot_atomic(&VIRTUAL);
    if prev == slot {
        return;
    }
    VIRTUAL.store(slot.unwrap_or(NONE), Relaxed);
    RUMBLE.store(0, Relaxed);
    match slot {
        Some(n) => log::line(format!("virtual pad in slot {n}")),
        None => log::line("virtual pad: no free XInput slot, wheel not presented to the game"),
    }
}

/// The slot the fake wheel reads (`None` outside fake-wheel mode): never picked for the virtual pad. Call
/// before [`install`]; a change takes effect at the next [`check`].
pub fn reserve_slot(slot: Option<u32>) {
    RESERVED.store(slot.filter(|&s| s < SLOTS).unwrap_or(NONE), Relaxed);
}

/// Patches `vodka.exe`'s `XInputGetState` / `XInputSetState` imports and picks the virtual slot.
pub fn install() -> Result<(), String> {
    // SAFETY: a null name gives the process's exe module, always loaded.
    let exe = unsafe { GetModuleHandleW(core::ptr::null()) };
    let get_slot = iat::find(exe, "xinput", "XInputGetState")?;
    // The original first, then the virtual slot, then the swap: no call reaches our hook before both are set.
    GET.origs[0].store(iat::read(get_slot), SeqCst);
    let c = connected();
    log::line(format!("xinput: pads connected at install: {c:?}"));
    set_virtual_slot(pick_virtual(c, slot_atomic(&RESERVED)));
    let prev = GET.install(get_slot, get_state as GetFn as usize)?;
    log::line(format!("xinput hooked: XInputGetState import at {get_slot:#x}, chaining to {prev:#x}"));
    let set = iat::find(exe, "xinput", "XInputSetState").and_then(|slot| {
        SET.install(slot, set_state as SetFn as usize).map(|prev| (slot, prev)).map_err(|e| format!("XInputSetState: {e}"))
    });
    match set {
        Ok((slot, prev)) => {
            log::line(format!("xinput hooked: XInputSetState import at {slot:#x}, chaining to {prev:#x}"))
        }
        Err(e) => log::line(format!("xinput: XInputSetState not hooked ({e}), no game rumble on the wheel")),
    }
    Ok(())
}

/// Checks one hooked slot (re-patching it if another module took it) and logs what happened.
fn check_slot(hook: &Hook, ours: usize, name: &str) {
    match hook.check(ours) {
        Steal::Ours | Steal::GivenUp => {}
        Steal::Repatched { n, target } => log::line(format!(
            "xinput: {name} import re-patched by another module; our hook put back on top, chaining to {target:#x} (re-patch {n}/{MAX_REPATCH})"
        )),
        Steal::Failed(e) => log::line(format!("xinput: {name} import re-patched by another module; putting ours back failed: {e}")),
        Steal::GaveUp(now) => log::line(format!(
            "xinput: {name} import re-patched again (now {now:#x}); gave up after {MAX_REPATCH} re-patches, the other module comes first"
        )),
    }
}

/// Every 2 s from the runtime: re-patch detection and re-patching, the chain check (`focused` = the game window
/// exists and is focused) and the virtual slot re-check (a real pad that appeared in it, or fake-wheel mode
/// reserving it, moves the virtual pad to the next free slot).
pub fn check(focused: bool) {
    check_slot(&GET, get_state as GetFn as usize, "XInputGetState");
    if GET.stolen() {
        let verdict =
            CHAIN.lock().unwrap_or_else(PoisonError::into_inner).update(GET_CALLS.load(Relaxed), Instant::now(), focused);
        match verdict {
            Some(Chain::StillChained) => {
                log::line("xinput: XInputGetState hook still called after another module re-patched the import")
            }
            Some(Chain::NotCalled) => log::line(
                "xinput: XInputGetState hook no longer called (the game reaches XInput without going through ours)",
            ),
            None => {}
        }
    }
    check_slot(&SET, set_state as SetFn as usize, "XInputSetState");
    if GET.orig(0) != 0 {
        set_virtual_slot(next_virtual(slot_atomic(&VIRTUAL), connected(), slot_atomic(&RESERVED)));
    }
}

/// The virtual pad's slot, if it has one.
pub fn virtual_slot() -> Option<u32> {
    slot_atomic(&VIRTUAL)
}

/// The virtual pad's state (`None`: reported as not connected).
pub fn set_virtual(pad: Option<PadOut>) {
    let packet = pad.map(|p| PACKET.lock().unwrap_or_else(PoisonError::into_inner).next(p)).unwrap_or(0);
    PAD.store(pad, packet);
}

/// A slot reported as not connected to the game (the pad the fake wheel reads), or none. The virtual pad's
/// slot is never hidden (refused, logged once).
pub fn hide_slot(slot: Option<u32>) {
    let slot = slot.filter(|&s| s < SLOTS);
    let slot = match slot {
        Some(s) if slot_atomic(&VIRTUAL) == Some(s) => {
            if !HIDE_REFUSED_LOGGED.swap(true, Relaxed) {
                log::line(format!("xinput: not hiding slot {s}: it is the virtual pad's"));
            }
            None
        }
        other => other,
    };
    HIDDEN.store(slot.unwrap_or(NONE), Relaxed);
}

/// Motor speeds (left, right) the game last sent to the virtual pad.
pub fn take_rumble() -> (u16, u16) {
    let v = RUMBLE.load(Relaxed);
    ((v >> 16) as u16, v as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_slot_picks_first_empty() {
        assert_eq!(pick_virtual([true, false, false, false], None), Some(1));
        assert_eq!(pick_virtual([false, false, false, false], None), Some(0));
        assert_eq!(pick_virtual([true, true, false, true], None), Some(2));
        assert_eq!(pick_virtual([true, true, true, true], None), None);
    }

    #[test]
    fn fake_mode_never_takes_the_fake_slot() {
        assert_eq!(pick_virtual([false, false, false, false], Some(0)), Some(1));
        assert_eq!(pick_virtual([true, false, false, false], Some(0)), Some(1));
        assert_eq!(pick_virtual([false, true, true, true], Some(0)), None);
        assert_eq!(next_virtual(Some(0), [false, false, false, false], Some(0)), Some(1));
    }

    #[test]
    fn virtual_slot_moves_only_when_taken() {
        assert_eq!(next_virtual(Some(2), [true, false, false, false], None), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, false, false], None), Some(2));
        assert_eq!(next_virtual(Some(1), [true, true, true, true], None), None);
        assert_eq!(next_virtual(None, [true, true, false, true], None), Some(2));
    }

    #[test]
    fn packet_number_increments_only_on_change() {
        let mut p = Packet::default();
        let a = PadOut { rt: 10, ..PadOut::default() };
        let first = p.next(a);
        assert_eq!(p.next(a), first);
        let b = PadOut { rt: 11, ..a };
        assert_eq!(p.next(b), first.wrapping_add(1));
        assert_eq!(p.next(b), first.wrapping_add(1));
    }

    #[test]
    fn pad_round_trips_through_the_atomic_word() {
        let pad = PadOut { buttons: 0xF00F, lt: 7, rt: 250, lx: -32767, ..PadOut::default() };
        let st = unpack(pack(pad, 0x1_2345));
        assert_eq!((st.buttons, st.lt, st.rt, st.lx, st.packet), (0xF00F, 7, 250, -32767, 0x2345));
    }

    #[test]
    fn the_pad_cell_carries_every_stick() {
        let cell = PadCell::new();
        assert!(cell.load().is_none() && !cell.present());
        let pad = PadOut { buttons: 0x1234, lt: 9, rt: 200, lx: -32768, ly: 32767, rx: -1, ry: 12345 };
        cell.store(Some(pad), 77);
        let st = cell.load().expect("connected");
        assert!(cell.present());
        assert_eq!((st.buttons, st.lt, st.rt, st.lx, st.packet), (0x1234, 9, 200, -32768, 77));
        assert_eq!((st.ly, st.rx, st.ry), (32767, -1, 12345), "the right stick and LY reach the game");
        cell.store(None, 0);
        assert!(cell.load().is_none());
    }

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn chain_watch_reports_still_chained_once() {
        let t0 = Instant::now();
        let mut w = ChainWatch::new();
        assert_eq!(w.update(100, at(t0, 0), true), None);
        assert_eq!(w.update(600, at(t0, 2), true), None);
        assert_eq!(w.update(1100, at(t0, 4), true), Some(Chain::StillChained));
        assert_eq!(w.update(1600, at(t0, 6), true), None);
    }

    #[test]
    fn chain_watch_reports_a_stall_only_while_focused() {
        let t0 = Instant::now();
        let mut w = ChainWatch::new();
        assert_eq!(w.update(100, at(t0, 0), true), None);
        // unfocused: no calls is expected, the stall timer restarts
        assert_eq!(w.update(100, at(t0, 6), false), None);
        assert_eq!(w.update(100, at(t0, 8), true), None);
        assert_eq!(w.update(100, at(t0, 10), true), Some(Chain::NotCalled));
        assert_eq!(w.update(100, at(t0, 12), true), None);
    }

    #[test]
    fn repatch_on_steal_updates_orig_and_stops_after_5() {
        const OURS: usize = 0x5000;
        const REAL: usize = 0x1000;
        // A heap cell standing in for the import slot.
        let cell = Box::new(AtomicUsize::new(REAL));
        let slot = &*cell as *const AtomicUsize as usize;
        thread_local! {
            static D: Cell<usize> = const { Cell::new(0) };
        }
        let hook = Hook::new(&D);
        assert_eq!(hook.check(OURS), Steal::Ours, "not hooked yet");
        assert_eq!(hook.install(slot, OURS), Ok(REAL));
        assert_eq!((cell.load(SeqCst), hook.orig(0)), (OURS, REAL));
        assert_eq!(hook.check(OURS), Steal::Ours);
        assert!(!hook.stolen());
        for n in 1..=MAX_REPATCH {
            let theirs = 0x2000 + n * 0x100;
            cell.store(theirs, SeqCst);
            assert_eq!(hook.check(OURS), Steal::Repatched { n, target: theirs });
            assert_eq!(cell.load(SeqCst), OURS, "ours on top again");
            assert_eq!(hook.orig(0), theirs, "the outermost call chains to theirs");
            // A module that chains to what it found (ours) calls back in: one level down each time.
            assert_eq!(hook.orig(1), if n == 1 { REAL } else { theirs - 0x100 });
            assert_eq!(hook.orig(n), REAL);
            assert_eq!(hook.orig(n + 5), REAL, "deeper than the levels: the real function");
        }
        assert!(hook.stolen());
        // A sixth steal is left alone, logged once.
        cell.store(0x9000, SeqCst);
        assert_eq!(hook.check(OURS), Steal::GaveUp(0x9000));
        assert_eq!(cell.load(SeqCst), 0x9000, "not re-patched");
        assert_eq!(hook.check(OURS), Steal::GivenUp);
        assert_eq!(hook.orig(0), 0x2000 + MAX_REPATCH * 0x100);
    }

    #[test]
    fn nested_calls_count_depth_per_thread_and_per_hook() {
        thread_local! {
            static A: Cell<usize> = const { Cell::new(0) };
            static B: Cell<usize> = const { Cell::new(0) };
        }
        let (get, set) = (Hook::new(&A), Hook::new(&B));
        assert_eq!(get.enter(), 0);
        assert_eq!(set.enter(), 0, "a SetState call inside a GetState call is an outermost call");
        assert_eq!(get.enter(), 1);
        get.leave();
        set.leave();
        get.leave();
        assert_eq!(get.enter(), 0);
        get.leave();
        get.leave();
        assert_eq!(get.enter(), 0, "never below zero");
        get.leave();
    }

    #[test]
    fn a_slot_put_back_before_the_swap_saves_nothing() {
        thread_local! {
            static D: Cell<usize> = const { Cell::new(0) };
        }
        const OURS: usize = 0x5000;
        let cell = Box::new(AtomicUsize::new(0x1000));
        let slot = &*cell as *const AtomicUsize as usize;
        let hook = Hook::new(&D);
        assert_eq!(hook.install(slot, OURS), Ok(0x1000));
        // Already ours when patch_slot re-reads it: no new original (it would chain to itself), no attempt used.
        assert_eq!(iat::patch_slot(slot, OURS, &|_| panic!("nothing to save")), Ok(OURS));
        cell.store(0x2000, SeqCst);
        assert_eq!(hook.check(OURS), Steal::Repatched { n: 1, target: 0x2000 });
        assert_eq!(hook.orig(0), 0x2000);
    }

    #[test]
    fn call_watch_tells_started_once_and_no_calls_after_30_focused_seconds() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut w = CallWatch::default();
        assert_eq!(w.update(0, ms(0), true), None);
        assert_eq!(w.update(5, ms(1000), true), None, "first calls seen");
        assert_eq!(w.update(400, ms(2900), true), None);
        assert_eq!(w.update(500, ms(3000), true), Some(CallNews::Started(500)), "2 s after the first call");
        assert_eq!(w.update(900, ms(5000), true), None, "told once");

        let mut w = CallWatch::default();
        // Unfocused time does not count.
        assert_eq!(w.update(0, ms(0), false), None);
        assert_eq!(w.update(0, ms(60_000), false), None);
        for s in 1..30 {
            assert_eq!(w.update(0, ms(60_000 + s * 1000), true), None);
        }
        assert_eq!(w.update(0, ms(90_000), true), Some(CallNews::NoCalls));
        assert_eq!(w.update(0, ms(120_000), true), None, "told once");
    }
}
