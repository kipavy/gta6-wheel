# VODKA input research: SDL3, pad merging, virtual pad without disabling SDL

Installed VODKA: **0.7.0** (top of `%LOCALAPPDATA%\VODKA\CHANGELOG.md`). Source read at tag `v0.7.0` =
commit `ad61e45` (skuza-oss/vodka), cloned to
`<local path>`.
Paths below are relative to `crates/larp-hle/src/modules/` unless stated.

## 0. Correction to our premise (important)

**Disabling SDL does not break DualSense / DualShock 4 in VODKA's default mode.** Sony pads are read by
VODKA's own HID reader (`gameinput/playstation.rs`), not by SDL:

- `gameinput/sdl.rs:98-110`, `:346-351`: unless the PS input mode prefers SDL, VODKA sets SDL hints
  `SDL_JOYSTICK_HIDAPI_PS4=0`, `SDL_JOYSTICK_HIDAPI_PS5=0` and `SDL_GAMECONTROLLER_IGNORE_DEVICES=<Sony VID/PIDs>`,
  so SDL never sees Sony pads.
- `gameinput.rs:623-634`: the HID reader is sampled whenever `mode != Off` and no SDL slot is a PlayStation pad,
  **whatever the host source is (SDL or XInput)**.
- Mode comes from `LARP_DUALSENSE` (`gameinput/playstation.rs:1074-1113`, unset = `Auto`). The launcher sets it
  from its "PlayStation input" setting (`launcher/src-tauri/src/process.rs:578-589`): Auto = nothing set;
  Native = `LARP_DUALSENSE=native LARP_DS_SDL=0`; SDL = `LARP_DUALSENSE=auto LARP_DS_SDL=1`.
- A user's log (`%LOCALAPPDATA%\VODKA\logs\play.log`, 2026-12-13 22:44) shows
  `host pads: PlayStation pads left to the HID reader` then `host pads: from SDL 3.4.20`: he is in Auto.

So with `LARP_SDL_PATH` forced empty, what is really lost is: (a) pads only SDL sees that are neither XInput nor
Sony (Switch Pro, 8BitDo/generic in DInput mode, etc.), (b) DualSense only if the launcher's PS input is set to
"SDL". Our log line in `port-vodka/src/runtime.rs:110` ("DualShock/DualSense support is off") is wrong for Auto.

Two caveats that hold in both SDL and XInput paths:
- **Native mode kills the wheel**: `gameinput.rs:708-717` — with `LARP_DUALSENSE=native` and a Sony pad
  reporting, *all host pads are dropped* (`pads.fill(None)`), our virtual pad included. Log a warning if we see
  `LARP_DUALSENSE=native`.
- The HID pad cannot be masked by any of our hooks (it never goes through XInput or SDL); see §2/§3.

## 1. How VODKA loads and calls SDL3

- **Dynamic load, no static import**: `gameinput/sdl.rs:176-204` — `LoadLibraryW(<LARP_SDL_PATH or exe dir>\SDL3.dll)`
  then `GetProcAddress` for each function (macro `api!`, `:133-173`). Both are `windows_sys` imports, i.e. entries
  in **vodka.exe's own IAT** (larp-hle is linked into vodka.exe; the strings `SDL_GetGamepadAxis`/`SDL3.dll`/
  `GetProcAddress` are in the installed vodka.exe). Bound once, at hub start.
- Functions bound (`sdl.rs:154-173`): `SDL_GetVersion, SDL_SetMainReady, SDL_SetHint, SDL_Init, SDL_Quit,
  SDL_GetError, SDL_free, SDL_SetJoystickEventsEnabled, SDL_SetGamepadEventsEnabled, SDL_UpdateGamepads,
  SDL_GetGamepads, SDL_OpenGamepad, SDL_CloseGamepad, SDL_GamepadConnected, SDL_GetGamepadName,
  SDL_GetGamepadButton, SDL_GetGamepadAxis, SDL_RumbleGamepad`. No events (both disabled, `:357-359`), no
  SDL_malloc, no trigger-effect / LED / sensor calls.
- Start: `SDL_SetMainReady`, hints (`:86-96`: `SDL_TIMER_RESOLUTION=0`, `SDL_NO_SIGNAL_HANDLERS=1`,
  `SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1`) + the Sony hints, then `SDL_Init(SDL_INIT_GAMEPAD=0x2000)` (`:336-371`).
- **Thread**: one dedicated thread "gameinput: sdl" owns SDL (`sdl.rs:303-333`, `:457-483`); started from
  `host()` (`gameinput.rs:1738-1748`) inside the lazy `HUB` (`gameinput.rs:1750`), i.e. at the title's first
  `GameInputCreate`. `start()` waits up to 10 s (`START_WAIT`, `sdl.rs:47`) for init; failure ⇒ XInput source.
- **Rate**: `TICK = 1 ms` (`sdl.rs:45`); each tick (`:486-493`): pump this thread's window messages,
  `SDL_UpdateGamepads`, `plug()` (= `SDL_GetGamepads` + `SDL_free`, `SDL_GamepadConnected` per open pad, open/close),
  `read()` (15× `SDL_GetGamepadButton` + 6× `SDL_GetGamepadAxis` per open pad), `rumble()`.
- Slots: `PADS = 4` (`gameinput.rs:85`); `plug()` opens **every** listed gamepad into the lowest free slot in
  `SDL_GetGamepads` order (`sdl.rs:495-553`); a listed id that fails to open is not retried while listed.
  `is_playstation` is decided by name (`sdl.rs:242-250`: "dualsense/dualshock/playstation/ps5/ps4/sony"); a
  slot flagged PlayStation turns the HID reader off (`gameinput.rs:632`).
- Conversion (`sdl.rs:408-430`): sticks `v/32767` clamped, Y negated; triggers `v/32767` clamped 0..1. **No dead
  zone.** Snapshot handed to the hub's poll thread (`sdl.rs:278-301`), which reads it every `POLL = 8 ms`
  (`gameinput.rs:93`, `:1526-1533`).

## 2. How pads are merged into one Xbox pad

`merged()` — `gameinput.rs:344-363`, per field:
- buttons: **OR** of all pads;
- each trigger: **max**;
- each stick: the **stick pushed furthest** (largest x²+y², whole stick taken from that pad).

Then (`gameinput.rs:684-691`, poll at `:1574-1622`): in Auto, the HID Sony pad is merged the same way with the
host pads; in Both/Native-without-HID it is layered with `with_keys` (non-zero wins). Keyboard fallback/`menu_input`
on top (`:365-378`, `:419-478`; F10 menu zeroes the pad).

Consequences for the wheel:
- Triggers: max ⇒ a real pad's trigger at rest (0) never fights; if the player squeezes it, it wins over a lighter
  pedal.
- Steering (LX): the pad with the bigger left-stick vector wins *as a whole stick*. Wheel near centre (|x| small)
  loses to any real-stick drift above it ⇒ visible "dead spot"/jitter near centre. **Masking the real pad's LX is
  needed** for clean small steering.
- Auto-mode HID de-dup (`gameinput.rs:480-596`, `HidPresses`/`HostOverlap`): a new DualSense button/trigger press
  within 2 polls (16 ms) of a host button edge or trigger jump > 0.25 is rejected as a "remapper duplicate". Our
  virtual pad is a host pad, so a pedal stab at the same instant as a DualSense press can eat that press. Rare,
  harmless for driving; sticks never filtered.

Rumble routing (`gameinput.rs:724-777`, thread at `:1534-1567`):
- Auto: **one** target — the last host slot that had a press edge (`AutoHid::route`, `:642-681`), else the HID pad,
  else the first host slot. When the target changes, the old one is sent 0/0.
  ⇒ If the player last touched the DualSense, rumble goes to it and **our virtual pad gets 0/0** (no FFB rumble)
  until the wheel produces a press edge (a button or a pedal crossing 0.25 counts).
- Both / Off: every host slot + every HID pad. Native: HID only if present.
- Sent from thread "gameinput: rumble" every 8 ms **only when the title submitted a new request** or the
  feedback settings changed (`gameinput/feedback.rs:82-86`). XInput path: `XInputSetState(slot)` only for slots
  marked connected (`gameinput.rs:2493-2509`). SDL path: `SDL_RumbleGamepad(low, high, 2000 ms)` re-sent every
  1 s while non-zero, `0,0,0` to stop (`sdl.rs:48-53`, `:584-622`).

## 3. Options to inject a virtual pad without disabling SDL

### A. Hook `GetProcAddress` in vodka.exe's IAT and wrap the SDL functions (recommended)
We already patch vodka.exe IAT slots (`port-vodka/src/iat.rs`, `xinput_hook.rs`). Patch every `GetProcAddress`
import of vodka.exe (there may be two descriptors: `kernel32.dll` and `api-ms-win-core-libraryloader-*`;
`iat::find` returns the first match only — patch all). When `hModule` is the SDL3 module
(`GetModuleFileName` ends in `SDL3.dll`) and the name is one we wrap, return our wrapper and keep the real
pointer (resolve it with the real GetProcAddress). Everything else passes through.
- Wrap: `SDL_GetGamepads` (append a fake id, e.g. `0xFFFF_FF00`; allocate the new array with the real `SDL_malloc`
  — resolved by us — and `SDL_free` the original; drop real ids we hide), `SDL_OpenGamepad` (fake id → sentinel
  pointer = address of a static of ours; never pass the fake id to SDL), `SDL_GamepadConnected`,
  `SDL_GetGamepadName` (sentinel → e.g. `"gta6_wheel"`; **must not contain ps4/ps5/sony/playstation/dualshock/
  dualsense**, or VODKA turns off the HID reader), `SDL_CloseGamepad` (sentinel → no-op), `SDL_GetGamepadAxis`
  / `SDL_GetGamepadButton` (sentinel → our PadOut in SDL units: sticks ±32767 with **Y down-positive**, triggers
  0..32767; real pad → call real, record raw, return 0 for masked fields), `SDL_RumbleGamepad` (record
  `(low, high)` for *every* gamepad incl. sentinel = the title's motor request whatever the target; sentinel →
  return true without calling SDL; real pad → pass through).
- Masking: while the wheel is in use, return 0 for LX (axis 0) and LT/RT (4/5) of real SDL pads (raw kept for
  passthrough). Clean, per-field, per-pad.
- Reading the real pad (fake-wheel mode / passthrough): the values VODKA reads pass through our axis/button
  wrappers on VODKA's SDL thread at ~1 kHz — cache them. For a pad to *hide* from VODKA (old "hidden slot"),
  filter its id out of `SDL_GetGamepads`, open it ourselves with the real `SDL_OpenGamepad` from inside the
  `SDL_UpdateGamepads`/`SDL_GetGamepads` wrapper (same thread, SDL refcounts handles), and read it there.
- Robustness: depends only on VODKA resolving SDL by name through GetProcAddress (`sdl.rs:198-201`) and SDL3's
  stable ABI. New SDL functions VODKA adds just pass through. Breaks if VODKA links SDL statically or resolves it
  from another module. Must be installed before hub start (we already act before `GameInputCreate`; mods load
  before the title is mapped: `apps/larp/src/main.rs:300-304`). Kerosene re-patches XInput slots; unknown for
  GetProcAddress, but we only need it at the single bind moment.
- FFB: rumble seen for all pads in the wrapper; still subject to Auto-mode routing to the DualSense (§2).

### B. Patch SDL3.dll itself (EAT entries or inline prologue hooks)
`LoadLibraryW` the same `SDL3.dll` early (respect `LARP_SDL_PATH`), then patch its export table (needs
trampolines within +4 GB of the module base, EAT holds u32 RVAs) or the function prologues (needs a hook engine
like minhook/retour). Catches every resolution path, so survives VODKA changing how it binds; same wrappers as A.
More code, and inline hooks are sensitive to SDL3.dll updates (VODKA bundles it; 3.4.20 now). Keep as fallback.

### C. SDL virtual joystick (`SDL_AttachVirtualJoystick` + `SDL_SetJoystickVirtualAxis/Button`)
VODKA opens every listed gamepad (`sdl.rs:515-552`), so a virtual joystick of type GAMEPAD (6 axes, ≥15 buttons,
non-Sony VID/PID and name) would be opened and merged, and VODKA's `SDL_RumbleGamepad` reaches the desc's
`Rumble` callback. Uses only public API, no patching. But: must attach after VODKA's `SDL_Init` (poll
`SDL_WasInit(SDL_INIT_GAMEPAD)`; never init SDL ourselves first — VODKA's Sony-ignore hints are set before its
init and SDL's joystick windows live on the init thread), we must reproduce `SDL_VirtualJoystickDesc`'s layout,
and **it cannot mask or hide the real pad**. Good if masking is dropped; otherwise A is needed anyway.

### D. VODKA-internal hooks (hub `merged()`, `Source::pad`, `playstation::pads_into`)
Unexported Rust functions in vodka.exe, found only by signature scanning; break on every VODKA build. Only way to
mask the HID DualSense. Not recommended.

## 4. Mod / plugin API

None. `apps/larp/src/mods.rs:1-5`, `:37-53`, `:204+`: native mods = every `.dll`/`.asi` in `mods\` (and
`LARP_MODS_DIR`) loaded with plain `LoadLibraryW` before the title starts; no export is called, no callback API.
The launcher "Mods" page (`launcher/src-tauri/src/mods.rs`) only lists/renames/enables files (and VISE plugins).
The only input injection VODKA offers is `LARP_INPUT_SCRIPT` (`gameinput/script.rs`), a file of timed steps for
unattended runs — not usable live.

## 5. Other input facts

- No dead zones or response curves on host input (`sdl.rs:408`, `gameinput.rs:2426`): the title applies its own.
  XInput triggers `/255`, SDL triggers `/32767`.
- `LARP_DS_TRIGGERS` (`gameinput/playstation.rs:181-204`): output only — forwards the title's DualSense
  adaptive-trigger effects, light bar, R2 vehicle notch and PS5 rumble curve to HID Sony pads; default on when a
  Sony pad is connected. Does not alter trigger input values; irrelevant to the wheel except that it shows the
  DualSense must stay on the HID reader (SDL mode loses these effects).
- XInput path: `XInputGetState` every 8 ms per connected slot; empty slots re-checked by a separate thread every
  1 s (`gameinput.rs:2385-2407`, `:2453-2487`). `xinput_connected()` (`:171-191`) calls XInputGetState once at
  startup even in SDL mode (prompt icons).
- SDL's own XInput use goes through SDL3.dll's imports, not vodka.exe's, so in SDL mode our XInput IAT hooks see
  no reads (only `xinput_connected`), and there is no double virtual pad if we keep both mechanisms.
- `xinput1_4.dll` in the VODKA folder (173 KB, 2026-12-05) is Kerosene's proxy (our `xinput_hook.rs` already
  notes it); SDL's XInput driver will load that same proxy.

## Recommendation: option A (GetProcAddress IAT hook + fake SDL gamepad), keep XInput hooks as fallback

Sketch:
1. `runtime::run` (or DllMain): stop overriding `LARP_SDL_PATH` by default (keep `force_xinput` as an ini option,
   e.g. `input_path = sdl|xinput`). Patch all vodka.exe `GetProcAddress` IAT slots → `gpa_hook`.
2. `gpa_hook(module, name)`: if `name` is not an ordinal and module is SDL3.dll and name ∈ wrapped set → store real
   fn, return wrapper. Also resolve real `SDL_malloc` once.
3. Wrappers (all run on VODKA's "gameinput: sdl" thread, ~1 kHz): fake id in `SDL_GetGamepads`; sentinel handle for
   open/connected/name/close; `SDL_GetGamepadAxis/Button` → virtual PadOut for the sentinel, masked + cached raw
   for real pads; `SDL_RumbleGamepad` → store title motor speeds (feed FFB) and swallow for the sentinel.
4. Shared state: the runtime thread writes the virtual PadOut + mask flags into atomics (as `PadCell` today);
   wrappers read them lock-free; raw real-pad values written back for fake-wheel/passthrough.
5. Keep the existing XInput hooks: if SDL3 is absent/fails, VODKA uses XInput and they work as today.
6. Health check ~15 s after `GameInputCreate`: if `SDL3.dll` is loaded but our wrappers were never bound, log it
   (VODKA changed how it binds) and tell the user to set `input_path = xinput`.

Risks:
- VODKA changing SDL binding (static link / other module) silently bypasses A → health-check log + ini fallback.
- Must never hand the fake id or sentinel to real SDL (crash) — guard every wrapper.
- Name of the fake pad must not look PlayStation (would disable the HID reader).
- DualSense (HID) cannot be masked; its stick can override small wheel angles when touched, and in Auto mode
  rumble follows the last-used pad (DualSense ⇒ no FFB rumble until the wheel produces a press edge).
- `LARP_DUALSENSE=native` + a Sony pad connected drops our pad entirely (both paths) → warn in the log.
- Running in VODKA's SDL thread: wrappers must be cheap and non-blocking (1 kHz, 21+ calls per pad per tick).
