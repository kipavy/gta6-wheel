//! XInput import hooks on `vodka.exe`: a virtual pad slot, a hidden slot, rumble capture.
//!
//! The hooks chain to whatever the import slots held when patched (the system DLL, or Kerosene's
//! `xinput1_4.dll` proxy). A module re-patching a slot after us (Kerosene re-writes it every ~10 s, run 8) is left
//! alone while a call counter on `XInputGetState` shows our hook is still called through it; once our hook stops
//! being called the slot is put back behind ours, at most once per 5 s ([`StealWatch`], [`Hook`]).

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
/// Calls into our `XInputGetState` hook.
static GET_CALLS: AtomicU64 = AtomicU64::new(0);
/// What to do when another module takes an import slot (runtime thread only).
static GET_WATCH: Mutex<StealWatch> = Mutex::new(StealWatch::new());
static SET_WATCH: Mutex<StealWatch> = Mutex::new(StealWatch::new());
static VIRTUAL: AtomicU32 = AtomicU32::new(NONE);
static HIDDEN: AtomicU32 = AtomicU32::new(NONE);
/// The slot the fake wheel reads: never used for the virtual pad.
static RESERVED: AtomicU32 = AtomicU32::new(NONE);
static HIDE_REFUSED_LOGGED: AtomicBool = AtomicBool::new(false);
/// Buttons (XInput bits) the real pads report as released: what the in-game menu navigates with, while it is open.
static MENU_MASK: AtomicU32 = AtomicU32::new(0);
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
/// When another module re-patches the slot, [`StealWatch`] decides what to do. Run 8: Kerosene re-writes the slot
/// every ~10 s and chains through what it found (our hook), so the slot is left to it as long as our hook is still
/// called. Only when our hook stops being called is the slot re-patched ([`Hook::repatch`]): what the slot now holds
/// becomes our new original and our hook goes back on top: game → ours → theirs → … → the real function.
///
/// The originals of the last [`LEVELS`] - 1 re-patches are kept (with the first one, the real function): a module
/// that chains to what it found in the slot (ours) calls back into our hook from inside it; that nested call
/// (counted per thread, [`Hook::enter`]) goes to the original of the level below, so the chain never loops. Deeper
/// than the kept levels, the first original (the real function) ends the chain.
pub(crate) struct Hook {
    /// How deep this thread is in this hook (or, for `XInputGetState`, in [`real_state`]): one counter per hook,
    /// so a `XInputSetState` call made inside a chained `XInputGetState` is not taken for a nested call.
    depth: &'static LocalKey<Cell<usize>>,
    /// The import slot's address (0: not hooked).
    slot: AtomicUsize,
    /// `origs[0]` what the slot held when first patched; re-patch `n` (1..) is kept in `origs[ring(n)]`.
    origs: [AtomicUsize; LEVELS],
    /// Re-patches so far (the current level).
    level: AtomicUsize,
}

/// Originals kept per hooked slot: the first one and the last `LEVELS - 1` re-patches.
pub(crate) const LEVELS: usize = 8;

/// Where re-patch `n` (1..) keeps its original.
fn ring(n: usize) -> usize {
    1 + (n - 1) % (LEVELS - 1)
}

impl Hook {
    pub(crate) const fn new(depth: &'static LocalKey<Cell<usize>>) -> Self {
        Hook {
            depth,
            slot: AtomicUsize::new(0),
            origs: [const { AtomicUsize::new(0) }; LEVELS],
            level: AtomicUsize::new(0),
        }
    }

    /// The original for a call `depth` levels deep in our own hook on this thread (0: the outermost call).
    pub(crate) fn orig(&self, depth: usize) -> usize {
        let level = self.level.load(SeqCst);
        // Below the first re-patch, or deeper than the kept levels: the first original (the real function).
        if depth >= level || depth >= LEVELS - 1 {
            return self.origs[0].load(SeqCst);
        }
        self.origs[ring(level - depth)].load(SeqCst)
    }

    /// Patches `slot` to `ours` (saving what it held as the first original); returns that original.
    pub(crate) fn install(&self, slot: usize, ours: usize) -> Result<usize, String> {
        let prev = iat::patch_slot(slot, ours, &|p| self.origs[0].store(p, SeqCst))?;
        self.slot.store(slot, SeqCst);
        Ok(prev)
    }

    /// What the slot holds when it is hooked and no longer holds `ours` (another module took it).
    pub(crate) fn taken(&self, ours: usize) -> Option<usize> {
        let slot = self.slot.load(SeqCst);
        if slot == 0 {
            return None;
        }
        let now = iat::read(slot);
        (now != ours).then_some(now)
    }

    /// Puts `ours` back on top of a taken slot, chaining to what it held: `Ok(Some(target))`, or `Ok(None)` when
    /// the slot was ours again (nothing saved).
    pub(crate) fn repatch(&self, ours: usize) -> Result<Option<usize>, String> {
        let slot = self.slot.load(SeqCst);
        if slot == 0 {
            return Ok(None);
        }
        let n = self.level.load(SeqCst) + 1;
        // The new original is stored (and the level raised) before the swap: the first call through our hook
        // already chains to it.
        let target = iat::patch_slot(slot, ours, &|p| {
            self.origs[ring(n)].store(p, SeqCst);
            self.level.store(n, SeqCst);
        })?;
        // Put back by someone else between the read and the swap: nothing was patched or saved.
        Ok((target != ours).then_some(target))
    }

    /// Enters this hook on this thread: the depth before (0: the outermost call).
    pub(crate) fn enter(&self) -> usize {
        self.depth
            .try_with(|d| {
                let v = d.get();
                d.set(v.saturating_add(1));
                v
            })
            .unwrap_or(MAX_DEPTH)
    }

    pub(crate) fn leave(&self) {
        let _ = self.depth.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

thread_local! {
    static GET_DEPTH: Cell<usize> = const { Cell::new(0) };
    static SET_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Calls deeper than this in our own hooks are refused (a chain that loops anyway).
pub(crate) const MAX_DEPTH: usize = LEVELS + 1;

/// After a steal is seen, this long before judging whether our hook is still called.
pub(crate) const STEAL_WAIT: Duration = Duration::from_secs(2);
/// At most one re-patch per slot this often.
pub(crate) const REPATCH_EVERY: Duration = Duration::from_secs(5);

/// What [`StealWatch`] has to tell (each only when the state changes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StealNews {
    /// The first steal of this slot (the slot now holds this).
    Taken(usize),
    /// Our hook is still called through the other module: the slot is left to it.
    Left,
}

/// What one check of a slot decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StealStep {
    /// Put our hook back on top now (it is no longer called).
    pub repatch: bool,
    pub news: Option<StealNews>,
}

/// The last state told for a slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Told {
    #[default]
    Nothing,
    Left,
    Repatched,
    Failed,
}

/// Decides, from the call counter, whether a slot another module took is re-patched (run 8). On a steal: wait
/// [`STEAL_WAIT`]; still called (the counter advanced while the slot was theirs) → left to them; not called while
/// the game polls (window focused) → re-patched, at most once per [`REPATCH_EVERY`], with no cap. Only state changes
/// are told: the first steal, "still called — leaving it", re-patched because no longer called (and a failure).
#[derive(Debug, Default)]
pub(crate) struct StealWatch {
    /// When the slot was seen taken (not ours since; another value written over theirs is the same steal).
    taken: Option<Instant>,
    /// The counter at the last check.
    calls: u64,
    first_told: bool,
    told: Told,
    last_repatch: Option<Instant>,
}

impl StealWatch {
    pub(crate) const fn new() -> Self {
        StealWatch { taken: None, calls: 0, first_told: false, told: Told::Nothing, last_repatch: None }
    }

    /// One check at `now`: `taken` = what the slot holds when not ours, `calls` = our hook's call counter, `polling` =
    /// the game should be polling (window focused).
    pub(crate) fn update(&mut self, taken: Option<usize>, calls: u64, now: Instant, polling: bool) -> StealStep {
        let advanced = std::mem::replace(&mut self.calls, calls) != calls;
        let Some(value) = taken else {
            self.taken = None;
            return StealStep::default();
        };
        let since = match self.taken {
            Some(since) => since,
            None => {
                // A new steal: judged after the wait.
                self.taken = Some(now);
                let news = (!std::mem::replace(&mut self.first_told, true)).then_some(StealNews::Taken(value));
                return StealStep { repatch: false, news };
            }
        };
        if now.saturating_duration_since(since) < STEAL_WAIT {
            return StealStep::default();
        }
        if advanced {
            let news = (std::mem::replace(&mut self.told, Told::Left) != Told::Left).then_some(StealNews::Left);
            return StealStep { repatch: false, news };
        }
        if !polling || self.last_repatch.is_some_and(|t| now.saturating_duration_since(t) < REPATCH_EVERY) {
            return StealStep::default();
        }
        self.last_repatch = Some(now);
        StealStep { repatch: true, news: None }
    }

    /// The re-patch decided by [`update`](Self::update) was done (`ok`) or failed: whether to tell it.
    pub(crate) fn repatched(&mut self, ok: bool) -> bool {
        if ok {
            // Ours again: the next steal is a new one, judged after its own wait.
            self.taken = None;
        }
        let k = if ok { Told::Repatched } else { Told::Failed };
        std::mem::replace(&mut self.told, k) != k
    }
}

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
        f => {
            // SAFETY: the saved original `XInputGetState`; arguments passed through unchanged.
            let r = unsafe { core::mem::transmute::<usize, GetFn>(f)(slot, out) };
            let hide = MENU_MASK.load(Relaxed) as u16;
            if r == ERROR_SUCCESS && hide != 0 && !out.is_null() {
                // SAFETY: a writable XINPUT_STATE (checked non-null) the original just filled.
                unsafe {
                    let mut st = out.read_unaligned();
                    st.buttons = menu_masked(st.buttons, hide);
                    out.write_unaligned(st);
                }
            }
            r
        }
    }
}

/// A real pad's buttons with the menu's navigation buttons released.
pub(crate) fn menu_masked(buttons: u16, hide: u16) -> u16 {
    buttons & !hide
}

/// The buttons the real pads report as released while the in-game menu is open (0: none).
pub fn set_menu_mask(buttons: u16) {
    MENU_MASK.store(u32::from(buttons), Relaxed);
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

/// One check of a hooked slot: what the watch decides with the `XInputGetState` call counter (the game polls it all
/// the time; `XInputSetState` follows the same verdict, it has no steady caller), re-patching when it says so, and
/// the lines for state changes only.
fn check_slot(hook: &Hook, watch: &Mutex<StealWatch>, ours: usize, name: &str, focused: bool) {
    let mut w = watch.lock().unwrap_or_else(PoisonError::into_inner);
    let step = w.update(hook.taken(ours), GET_CALLS.load(Relaxed), Instant::now(), focused);
    match step.news {
        Some(StealNews::Taken(now)) => log::line(format!(
            "xinput: {name} import taken by another module (now {now:#x}); checking in 2 s whether our hook is still called"
        )),
        Some(StealNews::Left) => log::line(format!(
            "xinput: {name}: our hook is still called through the other module — leaving it (it comes first)"
        )),
        None => {}
    }
    if !step.repatch {
        return;
    }
    match hook.repatch(ours) {
        Ok(Some(target)) => {
            if w.repatched(true) {
                log::line(format!(
                    "xinput: {name}: our hook was no longer called; re-patched, ours back on top chaining to {target:#x} \
                     (at most once per 5 s, told again only after another state)"
                ));
            }
        }
        Ok(None) => {}
        Err(e) => {
            if w.repatched(false) {
                log::line(format!("xinput: {name}: our hook was no longer called; putting ours back failed: {e}"));
            }
        }
    }
}

/// Every 2 s from the runtime: steal detection and re-patching (`focused` = the game window exists and is focused:
/// the game polls then) and the virtual slot re-check (a real pad that appeared in it, or fake-wheel mode reserving
/// it, moves the virtual pad to the next free slot).
pub fn check(focused: bool) {
    check_slot(&GET, &GET_WATCH, get_state as GetFn as usize, "XInputGetState", focused);
    check_slot(&SET, &SET_WATCH, set_state as SetFn as usize, "XInputSetState", focused);
    if GET.orig(0) != 0 {
        set_virtual_slot(next_virtual(slot_atomic(&VIRTUAL), connected(), slot_atomic(&RESERVED)));
    }
}

/// The driving inputs of every real XInput pad, raw (for the gamepad takeover). The slots with a pad are looked for
/// again every 2 s: reading an empty slot is slow.
pub fn real_drive(acc: wheel_core::takeover::PadDrive) -> wheel_core::takeover::PadDrive {
    static SLOTS_SEEN: Mutex<(Option<Instant>, [bool; 4])> = Mutex::new((None, [false; 4]));
    let mut seen = SLOTS_SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if seen.0.is_none_or(|t| now >= t) {
        *seen = (Some(now + std::time::Duration::from_secs(2)), connected());
    }
    let virt = virtual_slot();
    let mut out = acc;
    for (i, &on) in seen.1.iter().enumerate() {
        let slot = i as u32;
        if on && Some(slot) != virt {
            if let Some(st) = real_state(slot) {
                out = out.with(st.lx, st.lt, st.rt);
            }
        }
    }
    out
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

    /// Runs a watch over checks every 2 s from `from` to `to` (seconds): `slot(t)` what the slot holds when not
    /// ours, `calls(t)` the counter, `focused(t)`; a decided re-patch puts ours back (the slot reads ours until
    /// `slot` writes another value). Returns (t, step) for each check that decided or told something.
    fn run_watch(
        w: &mut StealWatch,
        t0: Instant,
        range: std::ops::Range<u64>,
        slot: impl Fn(u64) -> Option<usize>,
        calls: impl Fn(u64) -> u64,
        focused: impl Fn(u64) -> bool,
    ) -> Vec<(u64, StealStep, bool)> {
        let mut out = Vec::new();
        let mut ours_since: Option<(u64, Option<usize>)> = None;
        for t in range.step_by(2) {
            // After a re-patch the slot is ours until the other module writes a new value.
            let held = match ours_since {
                Some((_, v)) if slot(t) == v => None,
                _ => {
                    ours_since = None;
                    slot(t)
                }
            };
            let step = w.update(held, calls(t), at(t0, t), focused(t));
            let mut told = false;
            if step.repatch {
                told = w.repatched(true);
                ours_since = Some((t, slot(t)));
            }
            if step.repatch || step.news.is_some() {
                out.push((t, step, told));
            }
        }
        out
    }

    #[test]
    fn a_slot_still_called_through_the_other_module_is_left_alone() {
        // Run 8: Kerosene writes a new pointer every 10 s from 30 s and chains through ours: the game keeps polling
        // through our hook (the counter advances), so the slot is never re-patched, with no cap to reach.
        let t0 = Instant::now();
        let mut w = StealWatch::new();
        let kerosene = |t: u64| (t >= 30).then(|| 0x1000 + (t / 10) as usize * 0x10000);
        let steps = run_watch(&mut w, t0, 0..400, kerosene, |t| t * 60, |_| true);
        assert_eq!(
            steps,
            vec![
                (30, StealStep { repatch: false, news: Some(StealNews::Taken(0x1000 + 3 * 0x10000)) }, false),
                (32, StealStep { repatch: false, news: Some(StealNews::Left) }, false),
            ],
            "the first steal and 'still called — leaving it' told once each, nothing re-patched"
        );
    }

    #[test]
    fn a_slot_no_longer_called_is_repatched_rate_limited_and_without_a_cap() {
        // A module that does not chain: our counter stalls while the game window is focused. Re-patched 2 s after
        // the steal, then (the module taking it back at once) at most once per 5 s, forever; told once.
        let t0 = Instant::now();
        let mut w = StealWatch::new();
        let theirs = |t: u64| (t >= 10).then_some(0x7000 + t as usize);
        // The counter advances only while ours is on top: modelled as stalled from 10 s (each re-patch is taken back
        // at the next check, so our hook is never called again).
        let calls = |t: u64| t.min(10) * 60;
        let steps = run_watch(&mut w, t0, 0..200, theirs, calls, |_| true);
        assert_eq!(steps[0], (10, StealStep { repatch: false, news: Some(StealNews::Taken(0x7000 + 10)) }, false));
        assert_eq!(steps[1], (12, StealStep { repatch: true, news: None }, true), "re-patched after 2 s, told");
        let repatches: Vec<u64> = steps.iter().filter(|s| s.1.repatch).map(|s| s.0).collect();
        assert!(repatches.len() > 20, "no cap: {repatches:?}");
        for pair in repatches.windows(2) {
            assert!(pair[1] - pair[0] >= 5, "at most once per 5 s: {repatches:?}");
        }
        assert_eq!(steps.iter().filter(|s| s.2).count(), 1, "the re-patch told once");
        assert!(steps[2..].iter().all(|s| s.1.news.is_none()), "nothing else told: {steps:?}");
    }

    #[test]
    fn a_stalled_counter_while_unfocused_says_nothing() {
        let t0 = Instant::now();
        let mut w = StealWatch::new();
        // Taken at 0, the game unfocused (it may stop polling): never re-patched, never "left".
        let steps = run_watch(&mut w, t0, 0..60, |_| Some(0x9000), |_| 500, |_| false);
        assert_eq!(steps, vec![(0, StealStep { repatch: false, news: Some(StealNews::Taken(0x9000)) }, false)]);
        // Focused again, still stalled: re-patched at the next check.
        let step = w.update(Some(0x9000), 500, at(t0, 62), true);
        assert!(step.repatch && step.news.is_none(), "{step:?}");
    }

    #[test]
    fn the_watch_tells_each_change_of_state() {
        let t0 = Instant::now();
        let mut w = StealWatch::new();
        assert_eq!(w.update(None, 0, at(t0, 0), true), StealStep::default(), "ours: nothing");
        assert_eq!(w.update(Some(0x10), 100, at(t0, 2), true).news, Some(StealNews::Taken(0x10)));
        // Still called: left, told once.
        assert_eq!(w.update(Some(0x10), 200, at(t0, 4), true).news, Some(StealNews::Left));
        assert_eq!(w.update(Some(0x10), 300, at(t0, 6), true), StealStep::default());
        // The other module stops chaining: re-patched, told (another state).
        let step = w.update(Some(0x10), 300, at(t0, 8), true);
        assert!(step.repatch);
        assert!(w.repatched(true));
        assert_eq!(w.update(None, 300, at(t0, 9), true), StealStep::default(), "ours again after the re-patch");
        // Taken again, called through it this time: left, told again (another state).
        assert_eq!(w.update(Some(0x20), 300, at(t0, 10), true), StealStep::default(), "the first steal is told once");
        assert_eq!(w.update(Some(0x20), 400, at(t0, 12), true).news, Some(StealNews::Left));
        // A failed re-patch is told once, then a success.
        let step = w.update(Some(0x20), 400, at(t0, 14), true);
        assert!(step.repatch);
        assert!(w.repatched(false));
        assert!(!w.update(Some(0x20), 400, at(t0, 16), true).repatch, "5 s between tries");
        assert!(w.update(Some(0x20), 400, at(t0, 20), true).repatch);
        assert!(!w.repatched(false), "the same failure again: not told");
        assert!(w.repatched(true));
    }

    #[test]
    fn repatches_keep_the_last_levels_and_never_loop() {
        const OURS: usize = 0x5000;
        const REAL: usize = 0x1000;
        // A heap cell standing in for the import slot.
        let cell = Box::new(AtomicUsize::new(REAL));
        let slot = &*cell as *const AtomicUsize as usize;
        thread_local! {
            static D: Cell<usize> = const { Cell::new(0) };
        }
        let hook = Hook::new(&D);
        assert_eq!(hook.taken(OURS), None, "not hooked yet");
        assert_eq!(hook.repatch(OURS), Ok(None), "not hooked: nothing to do");
        assert_eq!(hook.install(slot, OURS), Ok(REAL));
        assert_eq!((cell.load(SeqCst), hook.orig(0)), (OURS, REAL));
        assert_eq!(hook.taken(OURS), None);
        // No cap: twenty re-patches, each chaining to what the slot held.
        let theirs = |n: usize| 0x2000 + n * 0x100;
        for n in 1..=20 {
            cell.store(theirs(n), SeqCst);
            assert_eq!(hook.taken(OURS), Some(theirs(n)));
            assert_eq!(hook.repatch(OURS), Ok(Some(theirs(n))), "re-patch {n}");
            assert_eq!(cell.load(SeqCst), OURS, "ours on top again");
            assert_eq!(hook.taken(OURS), None);
            assert_eq!(hook.orig(0), theirs(n), "the outermost call chains to theirs");
            // A module that chains to what it found (ours) calls back in: one level down each time, as far as the
            // kept levels; deeper (or below the first re-patch), the real function.
            for d in 1..LEVELS + 3 {
                let want = if d >= n || d >= LEVELS - 1 { REAL } else { theirs(n - d) };
                assert_eq!(hook.orig(d), want, "re-patch {n}, depth {d}");
            }
        }
        assert!(MAX_DEPTH > LEVELS - 1, "the depth guard stays above the kept levels");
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
        // Already ours when patch_slot re-reads it: no new original (it would chain to itself).
        assert_eq!(iat::patch_slot(slot, OURS, &|_| panic!("nothing to save")), Ok(OURS));
        assert_eq!(hook.repatch(OURS), Ok(None), "ours already: nothing saved, the level unchanged");
        assert_eq!(hook.orig(0), 0x1000);
        cell.store(0x2000, SeqCst);
        assert_eq!(hook.repatch(OURS), Ok(Some(0x2000)));
        assert_eq!((hook.orig(0), hook.orig(1)), (0x2000, 0x1000));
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
