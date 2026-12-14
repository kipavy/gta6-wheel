# GTA VI wheel mod — Phase 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One DLL dropped in VODKA's `mods\` folder that lets a PXN V99 (3 pedals, 6+1 H-shifter, paddles) drive GTA VI: no-dead-zone steering, pedals, H-pattern/sequential/automatic gearbox with clutch, basic force feedback.

**Architecture:** Rust workspace with three crates: `wheel-core` (wheel input, shaping, shifter logic, FFB model, settings, log; no game or port knowledge), `game-gta6-xbox-1021` (Manual-6's gearbox hook, adapted to take gear commands and report car state), `port-vodka` (the shipped `cdylib`: entry thread, `XInputGetState`/`XInputSetState` import hooks presenting the wheel as a virtual pad, fake-wheel test mode, wiring).

**Tech Stack:** Rust stable (MSVC, x86_64-pc-windows-msvc), `windows` crate for DirectInput 8, `windows-sys` for Manual-6's hook code, GitHub Actions `windows-latest` for builds; `wheel-core` unit tests also run in the Debian VM.

**Spec:** `docs/superpowers/specs/2026-12-13-wheel-mod-design.md` (read it first). Phase 2 (1:1 steering, physics FFB) is out of scope here and gets its own plan after reverse engineering.

## Global Constraints

- Nothing is installed on Killian's Windows PC. Builds run on GitHub Actions; artifacts are fetched with `gh run download`. Rust for quick `wheel-core` tests may be installed in the Debian VM (`ssh debian`), never on Windows.
- Game build: Xbox Series 1.0.2.1 only. Every game hook verifies its bytes first; on mismatch: log a warning, disable that feature, never crash.
- License GPL-3.0-or-later (Manual-6 and the ReVIctory wheel patch are GPL). Credit both, and VODKA, in the README.
- Shipped files: `gta6_wheel.dll` (in `VODKA\mods\`) and `gta6_wheel.ini` next to it (written with defaults if missing). Log: `gta6_wheel.log` next to it, truncated at each start.
- Settings: the ini is the only configuration (no UI). Reloaded live (checked every 500 ms). Invalid value → keep the default, log a warning, never fail.
- Story mode only; nothing online.
- Wheel active only while the player's car is detected; on foot the wheel sends no steering and no forces, and the player's real pad/keyboard work as stock.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. Wheel unplugged at start, unplugged mid-drive, or PXN driver missing → mod keeps running, retries every 3 s, logs it once per state change, pad play unaffected. (Task 6 test + Task 8 manual check.)
2. Alt-Tab / game window loses focus → forces released immediately, no stuck spring, reacquired on focus. (Task 6.)
3. Broken or partial ini (typos, out-of-range numbers, unknown keys, missing file) → defaults for the bad keys, one warning each, file written with defaults if missing. (Task 2.)
4. Getting out of the car while a gear is held or the clutch pressed → game's gear limits and drive state restored, no stick drift on foot from a wheel resting off-centre, resting Hall pedals (a few % noise) don't fire RT. (Tasks 3, 7, 8.)
5. Kerosene's `xinput1_4.dll` proxy present (Killian has it) and a real Xbox pad connected at the same time → the import hook still works, no duplicate input (fake-wheel mode hides the slot it reads). (Task 8.)

---

## File Structure

```
Cargo.toml                                  workspace, release profile (lto, panic = "abort")
.github/workflows/build.yml                 test + build on push; release on tag v*
crates/wheel-core/src/lib.rs                re-exports
crates/wheel-core/src/types.rs              shared types: RawWheel, WheelInput, PadOut, GearCommand, GearMode, CarState, Effects
crates/wheel-core/src/settings.rs           ini parse, defaults, default ini text, watcher
crates/wheel-core/src/log.rs                file logger
crates/wheel-core/src/shaping.rs            raw → WheelInput, WheelInput → PadOut
crates/wheel-core/src/shifter.rs            modes, H positions, paddles, clutch → GearCommand
crates/wheel-core/src/ffb.rs                Effects from car state + rumble
crates/wheel-core/src/dinput.rs             (windows) device discovery, polling, effects, probe
crates/game-gta6-xbox-1021/src/lib.rs       install(), set_driver(), player_car()
crates/game-gta6-xbox-1021/src/image.rs     find the mapped title image
crates/game-gta6-xbox-1021/src/gearbox/mod.rs   Manual-6 mod.rs, adapted
crates/game-gta6-xbox-1021/src/gearbox/hook.rs  Manual-6 hook.rs, unchanged
crates/port-vodka/src/lib.rs                DllMain → spawn runtime thread
crates/port-vodka/src/iat.rs                import-table patching
crates/port-vodka/src/xinput_hook.rs        virtual pad slot, hidden slot, rumble capture
crates/port-vodka/src/window.rs             find VODKA's game window, focus
crates/port-vodka/src/fakewheel.rs          pad + keyboard as a wheel (testing without a wheel)
crates/port-vodka/src/runtime.rs            the 250 Hz loop wiring everything
crates/port-vodka/src/probe.rs              Task 1 environment probe (kept as `probe_env = 1` setting)
dist/README.md                              install + settings, in French and English
docs/brother-checklist.md                   per-build test checklist for the brother
```

---

### Task 1: Scaffold, CI, and environment probe

Answers the four unknowns everything else rests on, on Killian's PC, before any real code: when the mod loads, where the title image is, how `vodka.exe` imports XInput, and whether the game window is findable.

**Files:**
- Create: `Cargo.toml`, `crates/*/Cargo.toml`, `crates/*/src/lib.rs` (empty modules), `crates/port-vodka/src/lib.rs`, `crates/port-vodka/src/probe.rs`, `.github/workflows/build.yml`, `.gitignore`, `LICENSE` (GPL-3.0 text)

**Interfaces:**
- Produces: `port_vodka::probe::run(log_path: &Path)`; the CI artifact `gta6_wheel.dll`.

- [ ] **Step 1: Create the GitHub repo** `kipavy/gta6-wheel` (visibility as Killian decides at plan review), push `main`.
- [ ] **Step 2: Workspace + CI.** `port-vodka` is `crate-type = ["cdylib"]`, lib name `gta6_wheel`. `build.yml` on `windows-latest`: `cargo test --workspace`, `cargo build --release -p port-vodka`, upload `target/release/gta6_wheel.dll` as artifact `gta6_wheel`. Run: `gh run watch` → green.
- [ ] **Step 3: Probe.** `DllMain` (`DLL_PROCESS_ATTACH`) spawns a thread running `probe::run(<dll dir>\gta6_wheel.log)`, which logs with millisecond timestamps since load:
  - `GetModuleFileNameW(NULL)` and the loaded modules (`EnumProcessModules`).
  - Every 50 ms for 120 s: whether `0x140000000` is readable and starts with `MZ`, and whether the 8 bytes at `0x145199c60` equal `41 57 41 56 41 55 41 54`; log only changes.
  - `vodka.exe`'s import descriptors whose DLL name contains `xinput` (case-insensitive), with each imported function name and its IAT slot address.
  - Every 1 s until found: top-level visible windows of this process (title, class, size).
- [ ] **Step 4: Run it.** `gh run download -n gta6_wheel -D <scratch>`, copy the DLL to `%LOCALAPPDATA%\VODKA\mods\`, launch GTA VI (VODKA), load a save, drive a car briefly, quit. Read the log.
- [ ] **Step 5: Record the answers** in `docs/probe-results.md` (load time vs image mapped, image base, XInput DLL name + whether `XInputGetState`/`XInputSetState` are in the IAT, window class) and commit. **Gate:** if the image is not at `0x140000000`, Task 7's `image.rs` must find it by scanning committed executable regions for the prologue + surrounding bytes instead; if XInput isn't in `vodka.exe`'s IAT, stop and report back before Task 8 (the hook point changes).
- [ ] **Step 6: Remove the DLL** from `VODKA\mods\` (Killian keeps a clean install between test builds).

---

### Task 2: Settings and log (core)

**Files:**
- Create: `crates/wheel-core/src/settings.rs`, `crates/wheel-core/src/log.rs`, `crates/wheel-core/src/types.rs` (only the types this task needs)
- Test: in-module `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `pub struct Settings { pub device: String, pub wheel_range_deg: f32, pub steer_lock_deg: f32, pub anti_deadzone: f32, pub axis_steer: AxisMap, pub axis_gas: AxisMap, pub axis_brake: AxisMap, pub axis_clutch: AxisMap, pub pedal_deadzone: f32, pub clutch_threshold: f32, pub shifter: [u8; 7] /* buttons for R,1..6; 0 = none */, pub paddle_up: u8, pub paddle_down: u8, pub mode_combo: Vec<u8>, pub default_mode: GearMode, pub require_clutch: bool, pub buttons: Vec<(u8, u16)> /* wheel button → XInput bit */, pub ffb: bool, pub spring: u32, pub spring_speed: u32, pub damper: u32, pub rumble: u32, pub probe: bool, pub probe_env: bool, pub fake_wheel: bool }`
  - `pub struct AxisMap { pub axis: Axis, pub invert: bool }`, `pub enum Axis { X, Y, Z, Rx, Ry, Rz, Slider0, Slider1, None }`
  - `impl Settings { pub fn parse(text: &str) -> (Settings, Vec<String>); pub const DEFAULT_INI: &'static str; }` (`Default` = `parse(DEFAULT_INI).0`)
  - `pub struct Watcher; impl Watcher { pub fn new(path: PathBuf) -> (Watcher, Settings); pub fn poll(&mut self) -> Option<Settings> }` — `new` writes `DEFAULT_INI` if the file is missing; `poll` re-parses when the modified time changed, at most every 500 ms.
  - `pub fn log::init(path: &Path)`; `pub fn log::line(msg: impl Display)` (timestamp `[  12.345]` seconds since init, flushes each line).

Defaults (the ini format is `key = value`, `#` comments, sections `[wheel] [pedals] [gearbox] [buttons] [ffb] [debug]` for readability only; keys are unique): `device = ""` (first FFB device that is not an Xbox pad), `wheel_range_deg = 900`, `steer_lock_deg = 225`, `anti_deadzone = 0.20` (0..0.6), `steer = X`, `gas = Y`, `brake = Rz`, `clutch = Slider0` (placeholders until the brother's probe log), `pedal_deadzone = 0.03` (0..0.3), `clutch_threshold = 0.6` (0.1..0.95), `shifter = 0,0,0,0,0,0,0`, `paddle_up = 0`, `paddle_down = 0`, `mode_combo = ` (empty = off), `default_mode = hpattern` (`automatic|sequential|hpattern`), `require_clutch = false`, `buttons = ` (`n=A,n=B,...`), `ffb = 1`, `spring = 30`, `spring_speed = 40`, `damper = 15`, `rumble = 50` (all 0..100), `probe = 0`, `probe_env = 0`, `fake_wheel = 0`. Axis values accept a trailing `-` for invert.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn defaults_parse_cleanly() { let (s, w) = Settings::parse(Settings::DEFAULT_INI); assert!(w.is_empty()); assert_eq!(s.steer_lock_deg, 225.0); assert_eq!(s.default_mode, GearMode::HPattern); }
#[test] fn bad_values_keep_defaults_and_warn() { let (s, w) = Settings::parse("spring = 400\nsteer = Q\nnope = 1\nanti_deadzone = abc"); assert_eq!(s.spring, 30); assert_eq!(s.axis_steer.axis, Axis::X); assert_eq!(w.len(), 4); }
#[test] fn inverted_axis_and_lists() { let (s, _) = Settings::parse("brake = Rz-\nshifter = 13,8,9,10,11,12,14\nbuttons = 1=A,2=B"); assert!(s.axis_brake.invert); assert_eq!(s.shifter, [13,8,9,10,11,12,14]); assert_eq!(s.buttons, vec![(1, 0x1000), (2, 0x2000)]); }
#[test] fn watcher_writes_missing_file_and_reloads() { /* temp dir: new() creates file with DEFAULT_INI; rewrite with spring = 70 and a later mtime; poll() after 500 ms → Some(s) with s.spring == 70; poll() again → None */ }
```

- [ ] **Step 2: Run** `ssh debian "cd ~/gta6-wheel && git pull -q && cargo test -p wheel-core settings"` → FAIL (not defined). (First time: install rustup in the VM if `cargo` is missing.)
- [ ] **Step 3: Implement** `settings.rs` and `log.rs` per the interfaces. Out-of-range numbers are rejected, not clamped. Button names for `buttons =` use XInput bits: `A 0x1000, B 0x2000, X 0x4000, Y 0x8000, LB 0x0100, RB 0x0200, L3 0x0040, R3 0x0080, UP 0x0001, DOWN 0x0002, LEFT 0x0004, RIGHT 0x0008, MENU 0x0010, VIEW 0x0020`.
- [ ] **Step 4: Run** the same command → PASS.
- [ ] **Step 5: Commit** `git add crates/wheel-core && git commit -m "core: settings and log"`.

---

### Task 3: Input shaping (core)

**Files:**
- Create: `crates/wheel-core/src/shaping.rs`; extend `types.rs`

**Interfaces:**
- Consumes: `Settings`, `AxisMap` (Task 2).
- Produces:
  - `pub struct RawWheel { pub axes: [i32; 8] /* X Y Z Rx Ry Rz S0 S1, DirectInput range 0..=65535 */, pub buttons: u128 /* bit n-1 = button n */, pub pov: Option<u16> /* hundredths of degrees */ }`
  - `pub struct WheelInput { pub steer: f32 /* -1..1 of the physical range */, pub gas: f32, pub brake: f32, pub clutch: f32 /* 0..1 */, pub buttons: u128, pub pov: Option<u16> }`
  - `pub struct PadOut { pub buttons: u16, pub lt: u8, pub rt: u8, pub lx: i16 }`
  - `pub fn to_input(raw: &RawWheel, s: &Settings) -> WheelInput`
  - `pub fn to_pad(input: &WheelInput, s: &Settings, in_car: bool, consumed: u128) -> PadOut` — `consumed` = buttons the shifter owns (shifter positions, paddles, combo), never forwarded.

Rules: axes normalise to 0..1 (pedals) or -1..1 (steer), invert applied; pedal below `pedal_deadzone` → 0, rescaled above. Steering: wheel angle = `steer * wheel_range_deg / 2`; stick = `clamp(angle / steer_lock_deg, -1, 1)`; nonzero stick mapped to `sign * (anti_deadzone + (1 - anti_deadzone) * |stick|)`; `lx` = stick × 32767. `in_car == false` → `lx = 0` and no forwarded wheel buttons (pedals still pass: Manual-6 finds the car by RT following the throttle). POV → D-pad bits.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn resting_pedals_send_nothing() { /* gas raw at 2% of range, pedal_deadzone 0.03 → to_pad(..).rt == 0 */ }
#[test] fn pedal_rescales_above_deadzone() { /* gas 51.5% raw → gas ≈ 0.5 (±0.01) */ }
#[test] fn steering_reaches_full_stick_at_lock() { /* range 900, lock 225: steer 0.5 (=225°) → lx == 32767; steer -0.25 (=-112.5°) → lx ≈ -(0.2+0.8*0.5)*32767 */ }
#[test] fn small_turn_jumps_past_game_deadzone() { /* steer tiny positive → lx >= 0.2*32767 */ }
#[test] fn on_foot_no_steer_no_buttons() { /* in_car false, steer 0.3, button 1 mapped A → lx == 0, buttons == 0, rt still follows gas */ }
#[test] fn consumed_buttons_never_forwarded() { /* button 13 mapped to A and in consumed → buttons & 0x1000 == 0 */ }
#[test] fn inverted_axis() { /* brake = Rz-: raw 0 → brake 1.0 */ }
```

- [ ] **Step 2: Run** `ssh debian "... cargo test -p wheel-core shaping"` → FAIL.
- [ ] **Step 3: Implement** `to_input` and `to_pad`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `core: input shaping`.

---

### Task 4: Shifter and modes (core)

**Files:**
- Create: `crates/wheel-core/src/shifter.rs`; extend `types.rs`

**Interfaces:**
- Consumes: `WheelInput`, `Settings`.
- Produces:
  - `pub enum GearMode { Automatic, Sequential, HPattern }`
  - `pub enum GearCommand { Automatic, Hold(i32) /* -1 reverse, 0 neutral, 1..=6 forward */, Sequential(i32) /* step this tick: -1, 0, +1 */ }`
  - `pub struct ShifterOut { pub command: GearCommand, pub clutch_disengaged: bool, pub mode: GearMode, pub consumed: u128, pub mode_changed: bool }`
  - `pub struct Shifter; impl Shifter { pub fn new(mode: GearMode) -> Self; pub fn update(&mut self, input: &WheelInput, s: &Settings) -> ShifterOut }`

Rules: `mode_combo` pressed (all its buttons down, rising edge) cycles HPattern → Sequential → Automatic → HPattern. HPattern: the shifter button that is down gives `Hold(gear)` (index 0 of `s.shifter` = reverse); none down = `Hold(0)`. With `require_clutch`, a change of position while `clutch < clutch_threshold` yields `Hold(0)` until the clutch is pressed with the lever in place. Sequential: paddle rising edge → `Sequential(±1)` for exactly one tick, else `Sequential(0)`. Automatic: `Automatic`; paddles in Automatic switch to Sequential (like real cars) and step. `clutch_disengaged = clutch >= clutch_threshold` in every mode except Automatic. `consumed` = all configured shifter, paddle and combo buttons.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn h_position_holds_gear_and_neutral_when_released() { /* shifter=[13,8,9,10,11,12,14]; button 9 down → Hold(2); none → Hold(0); 13 → Hold(-1) */ }
#[test] fn require_clutch_blocks_clutchless_shift() { /* require_clutch, clutch 0, move 8→9 → Hold(0); clutch 0.8 → Hold(2) */ }
#[test] fn paddle_steps_once_per_press() { /* Sequential: up held 3 ticks → Sequential(1), then Sequential(0), Sequential(0) */ }
#[test] fn paddle_in_automatic_goes_sequential() { /* Automatic + paddle_up edge → mode Sequential, command Sequential(1) */ }
#[test] fn combo_cycles_modes() { /* HPattern → combo → Sequential → combo → Automatic → combo → HPattern; held combo does not repeat */ }
#[test] fn clutch_threshold() { /* clutch 0.59 → false, 0.6 → true; Automatic → always false */ }
```

- [ ] **Step 2: Run** `... cargo test -p wheel-core shifter` → FAIL.
- [ ] **Step 3: Implement** `Shifter`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `core: shifter and gearbox modes`.

---

### Task 5: Force-feedback model (core)

**Files:**
- Create: `crates/wheel-core/src/ffb.rs`; extend `types.rs`

**Interfaces:**
- Produces:
  - `pub struct CarState { pub rpm: f32, pub top_rpm: f32, pub gear: i32, pub speed_fraction: f32 /* 0..1, estimate, see Task 7 */, pub refused: bool }`
  - `pub struct Effects { pub spring_coeff: i32, pub spring_sat: u32, pub damper_coeff: i32, pub shake_magnitude: u32, pub shake_period_us: u32 }` (DirectInput units, 0..=10000)
  - `pub fn compute(car: Option<&CarState>, rumble: (u16, u16), s: &Settings) -> Effects`

Rules: `car == None` or `!s.ffb` → all zero. Spring percent = `spring + spring_speed * speed_fraction`, capped at 100, ×100 → `spring_coeff`; `spring_sat = 10000`. Damper = `damper` × 100, halved above `speed_fraction` 0.5 (light at speed, heavy when parked). Shake magnitude = `max(low, high) / 65535 × rumble% × 10000`; period 25 ms from the high motor dominant, 60 ms from the low. `refused` → shake 6000 for this tick regardless (the runtime holds it ~150 ms).

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn no_car_no_force() { assert_eq!(compute(None, (65535, 65535), &d()), Effects::default()); }
#[test] fn spring_grows_with_speed() { /* spring 30, spring_speed 40: speed 0 → 3000; speed 1 → 7000; spring 80 speed 1 → 10000 */ }
#[test] fn damper_lighter_at_speed() { /* damper 15: speed 0.2 → 1500; speed 0.8 → 750 */ }
#[test] fn rumble_scaled() { /* rumble 50, low 65535 → magnitude 5000, period 60000 µs */ }
#[test] fn ffb_off_setting() { /* ffb false → all zero even with car */ }
```

- [ ] **Step 2: Run** `... cargo test -p wheel-core ffb` → FAIL.
- [ ] **Step 3: Implement** `compute`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `core: phase 1 force-feedback model`.

---

### Task 6: DirectInput device (core, Windows)

**Files:**
- Create: `crates/wheel-core/src/dinput.rs` (`#[cfg(windows)]`)

**Interfaces:**
- Consumes: `RawWheel`, `Effects`, `Settings`, `log::line`.
- Produces: `pub struct Wheel; impl Wheel { pub fn new() -> Wheel; pub fn poll(&mut self, s: &Settings, hwnd: Option<HWND>, focused: bool) -> Option<RawWheel>; pub fn apply(&mut self, e: &Effects); pub fn release(&mut self) }`

Behaviour: `DirectInput8Create` once. While no device: every 3 s enumerate `DI8DEVCLASS_GAMECTRL` attached devices; pick by `s.device` (substring of product name, or `VID_xxxx&PID_xxxx`), else the first with `DIDC_FORCEFEEDBACK` whose product name doesn't contain "Xbox"/"XInput". Data format `c_dfDIJoystick2` equivalent (axes X Y Z Rx Ry Rz, 2 sliders, 128 buttons, 4 POVs). Cooperative level `DISCL_EXCLUSIVE | DISCL_BACKGROUND` on the game window (required for FFB); turn off autocenter (`DIPROP_AUTOCENTER = DIPROPAUTOCENTER_OFF`); create spring (centre 0), damper and sine effects, started at zero. `poll`: if `!focused` → `release()` (unacquire, stop effects) and return `None`; if acquire/poll fails with `DIERR_INPUTLOST`/`DIERR_NOTACQUIRED` → reacquire; with `DIERR_UNPLUGGED` or repeated failure → drop the device, log `wheel lost`, back to discovery. `apply` only calls `SetParameters` when a value changed. `s.probe`: log `probe:` lines with every axis value and button bit that changed (and the device's product name / VID-PID on open). Log one line per state change: `wheel found: <name>`, `ffb: on|unsupported`, `wheel lost`, `no wheel (retrying every 3 s)`.

- [ ] **Step 1: Write failing tests** (pure parts only; device calls are verified on hardware in Task 9):

```rust
#[test] fn picks_by_name_or_vidpid() { /* pick(&[Dev{name:"Xbox Controller", ffb:true, vidpid:(0x045e,0x02ff)}, Dev{name:"PXN-V99", ffb:true, vidpid:(0x11ff,0x1211)}], "") → index 1; device "VID_11FF&PID_1211" → 1; device "nomatch" → None */ }
#[test] fn probe_diff_lists_only_changes() { /* probe_diff(&a, &b) with axis 2 and button 5 changed → two entries */ }
```

- [ ] **Step 2: Run** in CI: push, `gh run watch` → FAIL (not defined).
- [ ] **Step 3: Implement** `dinput.rs` with `pick(devs: &[Dev], wanted: &str) -> Option<usize>` and `probe_diff(a: &RawWheel, b: &RawWheel) -> Vec<String>` as testable helpers. Port the effect creation from the ReVIctory wheel patch (`runtime-patch/revictory-shvi-and-wheel.patch`, module `wheel::ffb`), dropping its two-spring split.
- [ ] **Step 4: Run** `gh run watch` → PASS.
- [ ] **Step 5: Commit** `core: DirectInput wheel and effects`.

---

### Task 7: Game layer — gearbox (Manual-6 adapted)

**Files:**
- Create: `crates/game-gta6-xbox-1021/src/gearbox/hook.rs` (Manual-6 `src/manual_gearbox/hook.rs`, verbatim, upstream commit noted in its header), `gearbox/mod.rs` (Manual-6 `mod.rs`, adapted), `image.rs`, `lib.rs`

**Interfaces:**
- Consumes: `GearCommand`, `CarState` (core).
- Produces:
  - `pub unsafe fn install() -> Result<(), String>` — waits (poll 50 ms, up to 10 min) until `image::base()` finds the image and the gearbox prologue matches, then hooks. Call from a background thread.
  - `pub fn set_driver(lt: f32, rt: f32, cmd: GearCommand, clutch_disengaged: bool)` — called every runtime tick.
  - `pub fn player_car() -> Option<CarState>` — `Some` while the player's gearbox was seen < 300 ms ago.
  - `image::base() -> Option<usize>` — `0x140000000` if it starts with `MZ` and the prologue matches at RVA `0x5199c60`; otherwise per Task 1's results.

Adaptation of Manual-6 `mod.rs`: remove the pad state machine (`Key`, `PadSide`, `PAD`, `step`, `filter_pad`, `KEYS`, `CLUTCH_KEY`, env vars, HUD thread, `set_in_vehicle`, `set_reading_sink`); `set_driver` stores triggers (feeding the player-car finder exactly as `filter_pad` did), the command and the clutch flag. `GearCommand::Automatic` → no clamping. `Hold(n)` → hold that gear (`-1` = the reverse index, `0` = neutral via the clutch's drive state 3, `n` = `first forward + n - 1`, clamped to the gearbox's own limits so mission caps win). An over-rev `Hold` (Manual-6's 115% check) → neutral until the command changes, and `refused = true` in `CarState` for that tick. `Sequential(step)` → Manual-6's existing up/down logic. Clutch disengaged → Manual-6's clutch (drive state 3 after the update, restored at next entry). Electric cars (wrapper flag `+0xf5`) never reach the hook: they get steering/pedals/FFB, no gearbox — `player_car()` is then `None`, so **steering is also off** in electric cars in phase 1 (known limit, logged once, listed in the README). `speed_fraction`: while engaged and not shifting, `(engine_speed / ratio[engaged]) / (top_speed / ratio[top gear])` clamped 0..1; otherwise decays 10%/s from the last value. Vehicle class (spec: wheel off on motorbikes, boats, aircraft): log the handling flags (`+0xf0`) and gear count with `car found`; boats/aircraft are expected never to reach this gearbox hook (verify in Task 8's drive); if motorbikes do, and a flag separates them in Killian's logs, `player_car()` returns `None` for them, otherwise wheel-on-bikes is a known phase 1 limit in the README. Car left (not seen > 300 ms) → nothing held: limits/drive state are restored per update as in Manual-6, so no leftover state.

- [ ] **Step 1: Keep Manual-6's tests** for the hook thunks and gear choice, adapting the pad tests away; add:

```rust
#[test] fn hold_maps_to_gear_index() { /* box: reverse 0, first 1, top 6: Hold(3) → index 3; Hold(-1) → 0; Hold(9) → clamped 6 */ }
#[test] fn over_rev_hold_goes_neutral_and_flags() { /* engine at 90% top in 4th, Hold(1) with ratio 3x → neutral, refused */ }
#[test] fn neutral_hold_uses_clutch_drive_state() { /* Hold(0) → drive state 3 written after update, restored at next entry */ }
#[test] fn speed_fraction_estimate() { /* engaged top gear at top revs → 1.0; 3rd at half revs with ratios [.., 2.0(3rd), .., 1.0(top)] → 0.25 */ }
```

- [ ] **Step 2: Run** `gh run watch` → FAIL.
- [ ] **Step 3: Implement** the adaptation and `image.rs`.
- [ ] **Step 4: Run** `gh run watch` → PASS.
- [ ] **Step 5: Commit** `game: Manual-6 gearbox driven by gear commands`.

---

### Task 8: VODKA port — virtual pad, fake wheel, runtime

**Files:**
- Create: `crates/port-vodka/src/{iat.rs, xinput_hook.rs, window.rs, fakewheel.rs, runtime.rs}`; modify `lib.rs` (DllMain spawns `runtime::run`, probe only when `probe_env = 1`)

**Interfaces:**
- Consumes: everything above.
- Produces (internal):
  - `iat::patch(module: HMODULE, dll_contains: &str, func: &str, new: usize) -> Result<usize, String>` (returns the previous pointer; works whatever the XInput DLL name/proxy is, e.g. Kerosene's `xinput1_4.dll`).
  - `xinput_hook::install() -> Result<(), String>`; `set_virtual(pad: Option<PadOut>)`; `hide_slot(slot: Option<u32>)`; `take_rumble() -> (u16, u16)`.
  - `window::game_window() -> Option<HWND>`, `window::focused(hwnd) -> bool`.
  - `fakewheel::read(slot: u32) -> RawWheel`.

Behaviour:
- Hooked `XInputGetState(slot)`: if `slot == hidden` → `ERROR_DEVICE_NOT_CONNECTED`. The virtual pad takes the first slot that the original reports empty at install time (re-evaluated if a real pad later appears there: move to the next empty one). For the virtual slot return the latest `PadOut` (with an incrementing `dwPacketNumber` when it changes). Other slots → original.
- Hooked `XInputSetState(virtual slot)` → store motor speeds for `take_rumble`, return success; others → original.
- `runtime::run`: `log::init`, `Watcher::new`, start `game::install()` on its own thread, `xinput_hook::install()`, then loop every 4 ms: settings `poll`; window/focus; `RawWheel` from `Wheel::poll` or, with `fake_wheel = 1`, from `fakewheel::read(0)` with `hide_slot(Some(0))`; `to_input`; `Shifter::update`; `game::set_driver(brake, gas, cmd, clutch_disengaged)`; `in_car = game::player_car().is_some()`; `to_pad(.., in_car, consumed)` → `set_virtual`; `ffb::compute(player_car, take_rumble(), s)` → `Wheel::apply` (hold a `refused` shake 150 ms). Log mode changes, car found/lost, gear changes.
- Fake wheel (Killian's PC, no wheel): pad slot 0 LX → steer (scaled so full stick = full physical range), RT → gas, LT → brake, LB held → clutch 1.0, keys `1`–`6` → shifter positions 1–6 (latched until another digit), `0` → neutral, `9` → reverse, `PageUp/PageDown` → paddles, `Insert` (setting `fake_mode_key`; was F11, which is Kerosene's noclip key) → mode combo; pad buttons A/B/X/Y pass as wheel buttons 1–4.

- [ ] **Step 1: Write failing tests** (pure helpers):

```rust
#[test] fn virtual_slot_picks_first_empty() { /* connected [true,false,false,false] → 1; [true,true,true,true] → None */ }
#[test] fn packet_number_increments_only_on_change() { /* same PadOut twice → same packet; changed → +1 */ }
#[test] fn fake_wheel_latches_digits() { /* press '3' → shifter button for gear 3 down; release '3' → still down; press '0' → none */ }
```

- [ ] **Step 2: Run** `gh run watch` → FAIL.
- [ ] **Step 3: Implement** the files.
- [ ] **Step 4: Run** `gh run watch` → PASS.
- [ ] **Step 5: End-to-end on Killian's PC** with `fake_wheel = 1` (ini next to the DLL), Kerosene in place and the Xbox pad connected. Pass when all hold, checked in game and in `gta6_wheel.log`:
  - log shows `gearbox hooked`, `xinput hooked`, `virtual pad in slot N`;
  - on foot: pad works as stock, no doubled input, no drift;
  - in a car: `car found` within ~2 s of pressing RT; LX steers with no dead zone; keys 1–6 select gears (`gear 3` in log, revs behave), `0` neutral revs free, LB clutch revs free, `9` reverse; Insert (`fake_mode_key`) cycles modes; PageUp/Down step in sequential; an over-rev downshift logs `refused`;
  - get out while in 3rd with LB held → car and player behave stock;
  - Alt-Tab during driving and back → no error loop in log.
- [ ] **Step 6: Commit** `port: VODKA virtual pad and runtime`.

---

### Task 9: Release packaging and the brother's first test

**Files:**
- Create: `dist/README.md`, `docs/brother-checklist.md`; modify `.github/workflows/build.yml` (on tag `v*`: create a GitHub **pre-release** with `gta6_wheel.dll` + `README.md`, via `GITHUB_TOKEN`)

**Interfaces:**
- Consumes: the built DLL; `Settings::DEFAULT_INI` (the README's settings table matches it key for key).

- [ ] **Step 1: README** (French first, English below): what it does; install = copy the DLL into `VODKA\mods`, wheel in PC mode with the PXN PC driver installed and the wheel plugged in before launch; first run writes the ini; how to run the probe (`probe = 1`) and send `gta6_wheel.log`; settings table; known limits (phase 1 steering still through the game's stick path, 8-bit pedals, no steering in electric cars, wheel active only once the car is detected, no menu); uninstall = delete the two files; credits (Manual-6 by jackonick, wheel-support by ChuangHoward902, VODKA, ikt's GTA V mod as design reference); GPL-3.0.
- [ ] **Step 2: Checklist** `docs/brother-checklist.md`: build 1 = probe only (turn the wheel lock to lock, each pedal fully, each shifter position R,1–6, both paddles, each button once, 2 s apart) → send log; build 2 = mapped axes/shifter from that log + FFB on → drive 10 min (city, motorway, a crash, kerbs), note per item: steering response, pedals, each gear, clutch, mode switch, centring strength, rumble, any oscillation → send log + notes.
- [ ] **Step 3: Tag** `v0.1.0-probe`, `gh run watch` → pre-release exists with both files. Send Killian the link for his brother.
- [ ] **Step 4: From the brother's probe log**, fill the V99 defaults in `DEFAULT_INI` (axes, `shifter`, paddles, `mode_combo`, `buttons`), add a test that `DEFAULT_INI` parses with those values, tag `v0.1.0`, run checklist build 2 with the brother, tune defaults from his notes. Phase 1 is released to the brother as final only after Killian has tried it and judges it good enough (spec decision).
- [ ] **Step 5: Commit** `release: README, checklist, pre-release workflow` (and later `defaults: PXN V99 mapping from probe`).
