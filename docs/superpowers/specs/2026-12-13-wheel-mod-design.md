# GTA VI wheel mod: design

Date: 2026-12-13. Status: approved by Killian 2026-12-13.

## Intent

Killian's brother plays GTA VI story mode on his own PC through **VODKA** (a VIctory-family layer running the Xbox
Series build 1.0.2.1) and owns a **PXN V99**: gear-driven force-feedback base (3.2 Nm, 270°/900° switch), 3 Hall
pedals (gas, brake, clutch), 6+1 H-shifter, paddles. Today the game only sees it as an Xbox pad (X-input mode): the
wheel feels like a stick, there is no real force feedback, no clutch, no H-pattern.

Goal: a mod that makes driving with that wheel **feel native**, like a game with real wheel support. Killian only
recommends it to his brother if it does. "Native" means, in order of weight:

1. Real force feedback driven by the car's physics (grip, understeer going light, weight transfer, kerbs, impacts,
   self-centering from the tyres), not just rumble.
2. 1:1 steering: wheel angle = front wheel angle, no stick dead zone, no stick smoothing.
3. Full-resolution pedals, a working clutch pedal.
4. Manual gearbox: H-shifter gear-by-gear, paddles sequential, clutch.

## Goals

- One mod file (`.asi`/`.dll`) dropped in VODKA's `mods\` folder; works with official VODKA updates.
- Phase 1 (known path): DirectInput wheel input, steering/pedals into the game, Manual-6-style gearbox with
  H-shifter + clutch pedal, basic FFB (speed-dependent spring, damper, game rumble as shake).
- Phase 2 (reverse engineering): steering written straight to the player's vehicle (1:1), FFB computed from vehicle
  physics read from game memory.
- Code split into three layers so other ports, and maybe an official PC release, can reuse it (see Architecture).
- Settings in an ini next to the mod, live-reloaded; a probe mode that logs every axis/button for setup.

## Non-goals

- Online play (story mode only; never load in any online context).
- Other wheels as a tested target (keep axis/button mapping configurable so they can work, but only the V99 is
  tuned).
- Any settings UI for now: the ini + live reload is the only way to configure, until the mod works well (Killian,
  2026-12-13). Later candidates: a separate settings window with live axes/FFB display, then maybe an in-game overlay
  (risky with VODKA's D3D12 + DLSS frame generation). Keep settings and live data behind a clean interface so a UI
  can be added without touching the core.
- Support for ports other than VODKA in the first release (the layering only keeps the door open).

## Anti-goals (it fails even if it "works")

- Steering that still feels floaty / delayed, or FFB that oscillates or fights the player at the centre.
- Requiring a VODKA fork or a patched `vodka.exe`; breaking on every VODKA update.
- Anything installed on Killian's PC beyond the built mod (no toolchain, no drivers, no vJoy).
- Breaking normal pad / keyboard play when the wheel is not used, or on foot.

## Constraints

- **Build**: GitHub Actions only (Windows runner, Rust MSVC). Killian's PC gets nothing but the artifact
  (`gh run download`). Reverse-engineering tools, if any, live in the Debian VM (`ssh debian`), never on Windows.
- **Testing**: Killian has GTA VI + VODKA but **no wheel**. Everything except wheel detection and FFB feel must be
  testable on his PC with a pad / keyboard standing in for the wheel and with logs. The brother tests on his own
  PC (VODKA + PXN PC driver) by dropping in the DLL and sending back the log. Borrowing the wheel for a weekend for
  final FFB tuning is the fallback.
- **Game build**: Xbox Series 1.0.2.1 only. Every game hook is located by byte pattern and verified; on mismatch the
  mod logs and disables that feature (never crashes the game).
- **License**: GPL-3.0-or-later (reuses GPL code from Manual-6 and the ReVIctory wheel patch).

## What exists (recon)

- **VODKA mod loading** (`apps/larp/src/mods.rs` in skuza-oss/vodka): `.dll`/`.asi` in `mods\` are `LoadLibraryW`'d
  before the title starts. Same mechanism as LarpCity.
- **VODKA pad path** (`crates/larp-hle/src/modules/gameinput.rs`): on Windows the host pads are read with
  `XInputGetState` (imported from `xinput1_4.dll`; Kerosene proves a proxy there works) and merged into a
  `PadState` (floats: sticks, triggers, buttons) handed to the title's emulated GameInput. Rumble goes out through
  `XInputSetState`. VODKA also has "duplicate input from remappers" detection in Auto mode.
- **Manual-6** (github.com/jackonick/Manual-6, GPL, Rust): hooks the game's gearbox update (`0x145199c60`, RVA
  `0x5199c60`) and clamps the allowed gear range to the driver's gear; SPEC.md documents gearbox fields, the drive
  state used for "no drive" (clutch), the handling-data pointer, and how it identifies the player's car (gearbox whose
  throttle follows the pad's RT). Sequential up/down only; clutch is a button.
- **ReVIctory wheel patch** (github.com/ChuangHoward902/wheel-support, GPL, Rust): `joyGetPosEx` input, axis/button
  mapping by env vars, DirectInput FFB thread (two springs, damper, sine shake from rumble), probe mode.
- **Prior art for FFB design**: ikt's *Manual Transmission & Steering Wheel Support* for GTA V (open source): FFB
  from tyre slip / aligning torque, H-shifter, clutch. Design reference; check its license before reusing code.

## Approaches

Considered:

- **A. Standalone mod in `mods\` (picked).** One DLL; works with official VODKA updates; same loading as LarpCity.
  Cost: steering/pedals must be fed into VODKA from outside (hook) instead of edited in its source.
- **B. VODKA fork with the wheel built in.** Simplest wiring (edit `gameinput.rs`), but VODKA releases almost daily:
  constant merges, and the brother would be stuck on our build.
- **C. External app + virtual Xbox pad (ViGEm).** Dropped: needs a retired driver, adds latency, background app.

Killian picked A ("let's do it" after A was recommended).

## Architecture

Three layers, one crate each (Rust workspace), so reuse means writing a new adapter, not a rewrite:

| Layer | Crate | Knows about | Contents |
|---|---|---|---|
| Core | `wheel-core` | nothing game- or port-specific | DirectInput device, axis/button mapping, curves, H-shifter/clutch state, FFB model (inputs: a `VehicleState`; outputs: effect parameters), settings + live reload, probe, logging |
| Game | `game-gta6-xbox-1021` | the 1.0.2.1 executable | pattern scans, gearbox hook (from Manual-6), player-vehicle detection, `VehicleState` reader, steering/pedal writer (phase 2) |
| Port | `port-vodka` (cdylib = the shipped DLL) | VODKA | entry point, how input reaches the title, rumble pass-through, in-vehicle detection |

### Phase 1

1. **Wheel input**: DirectInput 8, device picked by name/VID-PID from the ini (default: first device with FFB that
   is not an Xbox pad). Exclusive acquire only while the game window is focused. Axes: steering, gas, brake, clutch;
   H-shifter positions and paddles as buttons; all mappable. Probe mode logs every change.
2. **Into the game** (port layer): hook `XInputGetState` in `vodka.exe`'s import table and present the wheel as a
   virtual pad in a free slot (steering on left stick X with an anti-dead-zone + linear curve; gas/brake on RT/LT;
   wheel buttons mapped to pad buttons). The real V99 stays in PC/DirectInput mode so VODKA never sees it twice.
   Known limit: XInput triggers are 8-bit; acceptable for phase 1, removed in phase 2.
3. **Gearbox**: Manual-6's hook, extended: H-shifter position = hold that gear (neutral when no position), paddles
   sequential, analog clutch pedal past a threshold = Manual-6's "no drive" state (later: partial engagement if the
   drive state allows it). Rev-match refusal and reverse kept as in Manual-6.
4. **Basic FFB**: centering spring whose strength rises with speed, damper, game rumble (captured from
   `XInputSetState` for our virtual slot) as a periodic shake. Off on foot.
5. **On foot**: wheel input and forces off, wheel turns freely, pad/keyboard work as stock.

### Phase 2

6. **Vehicle state**: find in memory, per frame, for the player's vehicle: speed, steering angle (current and max
   lock), per-wheel slip / lateral force / load, suspension compression, surface/kerb contact, collision impulses.
   Method: the mod's own debug mode dumps candidate structures from the gearbox's handling pointer outward while
   Killian drives with a pad; offline analysis in the VM; each field then located by pattern.
7. **1:1 steering**: write the steering target (and gas/brake/clutch at full resolution) directly into the vehicle's
   input/control fields every physics step, bypassing the stick path; wheel lock mapped to the car's max steer angle.
8. **Physics FFB**: aligning torque from front lateral force/slip (goes light past the grip peak), weight transfer,
   kerb/road texture from suspension, impacts as jolts, low-speed friction; replaces the phase-1 spring. Tuned with
   the brother (or the borrowed wheel).

## Testing strategy

- **CI**: unit tests for the core (curves, H-shifter logic, clutch, FFB model from recorded `VehicleState` traces).
- **Killian's PC, no wheel**: a "fake wheel" setting maps a pad's stick/triggers/buttons (or keys) onto the wheel
  inputs; logs show mod load, hooks found, gears, vehicle state, and the FFB the mod would send.
- **Brother's PC**: probe log (all axes/buttons), then test builds with a short checklist per build; he sends the log.
  Builds downloadable as GitHub Actions artifacts or pre-releases.

## Decided by Killian

- Standalone mod in VODKA's `mods\` folder (approach A).
- Target hardware: PXN V99 with 3 pedals and 6+1 shifter; brother plays on his own PC on VODKA.
- Nothing installed on Killian's PC; builds on GitHub Actions.
- Full feel is the goal (real FFB, 1:1 steering, clutch, H-shifter), not just "it works".
- Phase 1 is a real release for the brother, once Killian has tried it and judges it good enough; it is the fallback
  if phase 2 stalls. So phase 1 gets polish, a release and a test checklist.
- Everything ships in one file: the gearbox (Manual-6 code) is built into the mod, nothing else to install.

## Calls made by Claude (Killian can override)

- **Steering ratio**: fixed realistic ratio with the V99 on 900°; the car's max steer angle is reached at a per-car
  wheel angle, and past it the FFB makes a software end-stop (as ikt's GTA V mod does). The wheel's physical range is
  an ini setting (default 900). Phase 1 approximates it with the stick-path gain.
- **Vehicle classes**: wheel active in cars, vans and trucks only. On motorbikes, boats and aircraft the wheel goes
  inactive (no input, no force) and the pad works as stock. Cars without a gearbox the hook sees (electric) get
  steering, pedals and FFB, no gearbox.
- **Gearbox modes**: automatic, sequential (paddles) and H-pattern + clutch, switched by a wheel button combo,
  default H-pattern. In H-pattern, no shifter position = neutral (realistic); casual driving uses automatic.

## Left to the builder

- Crate names, ini format and keys, log format.
- Whether phase 1's input path uses the IAT hook or a hook deeper in VODKA if the IAT route proves unreliable.
- FFB effect choice in DirectInput (constant force driven by the model vs. spring/damper effects) and update rate.
- Repo name and visibility (Actions minutes are free on public repos).

## Roadmap after phase 1 (decided by Killian, 2026-12-13)

Phase 1.5, before the rest of phase 2, in this order (each from data likely easy to locate: the per-vehicle handling
data the gearbox already points to, and collision events):

1. **Per-vehicle steering lock**: read the vehicle's max steering angle from its handling data; map wheel angle → stick
   per vehicle (a bus needs many turns of the wheel, a sports car few), even before 1:1 steering.
2. **Heavier wheel by vehicle mass**: scale spring and damper by the vehicle's mass from its handling data (bus/truck
   much heavier than a city car, especially when parked).
3. **Directional impacts** ("bumper car" feel the brother knows from his driving game): collision force and direction
   on the player's vehicle → a short constant-force jolt toward the side of the hit, scaled by impact strength; kerb
   hits as small jolts.

Then phase 2 proper: 1:1 steering and tyre-force FFB (grip, understeer going light, weight transfer).
