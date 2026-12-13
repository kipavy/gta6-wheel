# GTA VI wheel mod — Phase 1.5 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task.

**Goal:** The roadmap's phase 1.5, in Killian's order: per-vehicle steering lock, heavier wheel by vehicle mass, directional "bumper car" impacts. Plus what the month before the brother's test allows: VODKA's SDL input path (DualSense works, real pads masked while the wheel drives) and phase-1 leftovers.

**Architecture:** Same three crates. Game reads go in `game-gta6-xbox-1021` (new `vehicle.rs` for per-vehicle data, velocity), the maths in `wheel-core` (pure, unit-tested), wiring in `port-vodka`.

**Spec:** `docs/superpowers/specs/2026-12-13-wheel-mod-design.md` (§ "Roadmap after phase 1"). Research: `.superpowers/sdd/2026-12-13-wheel-mod-phase1/research-phase15.md` (game offsets) and `research-vodka-sdl.md` (VODKA input). Phase 1 plan and its Global Constraints still bind.

## Global Constraints

- Everything from the phase 1 plan's Global Constraints (no local installs, CI builds only, bytes verified before any hook/patch, never crash, ini-only settings reloaded live, story mode only, commit trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` + `Claude-Session: https://claude.ai/code/session_01KQAKEQ6deGEC4GMkY9LavX`).
- panic=abort in game: no `unwrap`/`expect`/indexing panics outside tests. Every game memory read guarded (ReadProcessMemory path in `image.rs`), sanity-ranged, and a failed/out-of-range read falls back to the phase-1 behaviour with one log line.
- Nothing may change a non-player car: any per-vehicle write or patch is gated on the player's vehicle (link/handle checks as in phase 1). Global code patches are forbidden unless the patched function is proven player-only; otherwise hook and filter.
- New ini keys get defaults that reproduce phase-1 behaviour when the game data is missing, and are documented in both README tables (the key test enforces it).
- Branch `phase15` off `phase1` (0ef0d43). Push only there.

## Decisions (controller rulings, Killian delegated: "fais le maximum")

- **Steering lock mapping:** wheel rotation for the game's full lock = clamp(lock_deg × `steer_ratio`, 180°, `wheel_range`), `steer_ratio` default 15 (real cars 12–20), heavy vehicles (mass ≥ `heavy_kg` 3500, once mass is known) use `steer_ratio_heavy` default 22. Lock from D+0x08 (sanity 0.17–1.4 rad, else `steer_lock_default_deg` 40). Past the game's lock the wheel saturates (and the FFB spring stiffens there — "end stop").
- **Game's speed-sensitive steering reduction** stays stock by default (`speed_steer_reduction = 1`); `0` removes it for the player's car only (hook filter, never the global byte patch). Revisit with the brother.
- **Impacts:** from the game's own velocity vector (Δv per 16 ms in the car's frame), not collision events (none found). Jolt = short constant force toward the hit side, magnitude ∝ lateral Δv, capped; vertical/kerb Δv → small jolt. Thresholds in the ini.
- **Mass:** found at runtime (Task 1's scan); until then FFB weight falls back to 1.0.

---

### Task 1: Discovery build (`research = 1`)

Killian drives with his pad (fake-wheel mode) in 3+ vehicles (city car, sports car, van/truck/bus) and the log answers what static analysis could not.
- Log once per vehicle entry: D, `f32 D+0x08` (and degrees), model handling H, gear count, wheel count `*(O+0x94)`.
- Every 250 ms while driving (research only): Y+0x1b8 steering, Y+0x1bc desired, front wheel `W+0x12bc` angles, the steering processor's P+0xe4 factor (find P via comp 0x0c's processor list + vtable base+0x6511ec0), game velocity length vs matrix-derived speed, angular velocity z.
- Mass scan: at each entry, dump every f32 in D[0..0x400], H[0..0x400] and the physics object `*(V+0x38)`[0..0x400] (and `*(+0x28)`) in a plausible mass range 500–40000; the controller diffs them across vehicles.
- Tests: pure helpers (float scan, range filters, degree conversion). All reads guarded; research off by default; nothing written to the game.

### Task 2: Per-vehicle steering lock
- `wheel-core`: `steer_from_wheel(wheel_deg, lock_deg, ratio, wheel_range) -> f32` (−1..1, saturating, no dead zone), with tests for small car / bus / missing lock / wheel_range smaller than needed.
- Game: read lock per vehicle entry from the link chain (S+0x48 → D+0x08), publish it like PLAYER_HANDLING. Fallback default.
- Wire into drive.rs (real wheel); fake mode keeps stick passthrough. FFB end-stop past the lock.
- Optional `speed_steer_reduction = 0`: player-only hook of the reduction (verify bytes at base+0x381c290 first; filter on the player's processor). Off by default.

### Task 3: Velocity and directional impacts
- Game: read linear/angular velocity (`*(*(V+0x38)+0x28)+0x80/+0x90`, valid when bit 0x20 of `*(V+0x38)+0x1a` clear) on the 16 ms speed thread; prefer it over position deltas when valid (keep deltas as fallback; log which source).
- `wheel-core`: impact detector (Δv in the car frame, lateral/longitudinal/vertical, thresholds, refractory 150 ms) → `Jolt{dir, magnitude, ms}`; FFB model adds a constant-force effect pulse. Tests with synthetic Δv traces (wall hit left, rear-end, kerb, hard braking must NOT jolt).
- DirectInput: constant-force effect created at zero, pulsed; respects the 20 ms pacing.

### Task 4: Heavier wheel by mass
- After Task 1's data: read mass; `wheel-core` weight factor = clamp((mass/1400)^0.5, 0.6, 2.0) scaling spring+damper (stronger when parked/slow), ini `weight_by_mass` (default 1), `weight_max`. Tests. Fallback 1.0.

### Task 5: VODKA SDL input path
- Per research-vodka-sdl.md §5: hook vodka.exe's GetProcAddress import, wrap the SDL3 gamepad calls: our virtual gamepad id in GetGamepads (non-PlayStation name), feed Axis/Button from our pad, mask real pads' LX/LT/RT (and LB when clutch) while the wheel drives, capture RumbleGamepad for every pad for FFB. Keep XInput hooks as fallback; stop forcing LARP_SDL_PATH by default (`keep_sdl` semantics revised: `input_path = auto|sdl|xinput`). Health-check log; warn on LARP_DUALSENSE=native.
- Fix the wrong runtime.rs:110 log text (DualSense is read by VODKA's HID reader).
- Tests: wrapper decision logic with a fake SDL table.

### Task 6: Phase-1 leftovers
- Pilot step h ends in a real N (Sequential/Automatic no longer hold R after the pilot).
- Deferred minors worth doing: probe-only note gated by `quiet`; `gear count now` de-dup; ini read with `from_utf8_lossy`.
