# Run 18: in-game tyre, surface and damage research (build 1.0.2.1)

Date: 2026-12-14. Offline, read-only analysis of `run18.log` (main log) and `run18-tyres.log` (4.1 MB) from the
scratchpad. Scripts: `scratchpad/r18/*.js` (Node only; nothing installed, repo untouched except this file).
One vehicle the whole session (0x262d70340, 1955 kg, 4 wheels, radius 0.3925 m, lock 39.5°). Offsets and names as in
`research-phase2.md` (W = wheel object, R2 = W+0x80, R1 = W+0xae0).

Confidence: **H** = several independent checks agree, **M** = consistent but one line of evidence or a small sample,
**G** = guess.

## 0. What the logs actually cover (read this first)

- The tyre logger runs only while the player is the seated driver **and** the drivetrain pointer is set. The pointer
  is cleared whenever the car stops (`link: drivetrain pointer cleared` at 180.8, 477.7, 639.8). Polling resumes as soon as the
  car moves. I checked every `research:` line above 3.6 km/h: **none is missing tyre data**. The only gaps are at a standstill.
- **No data at all while on foot** (467.9–475.9 and 621.7–638.7). So none of the four shots was sampled while it happened.
  The first shot at 474.6 has `mark: 5` with `veh=0x0`.
- **All four tyres were already flat at 639.90**, the first raw block after re-entering the car (638.7). That is 3.7 s
  **before** `mark: 7` (643.6). The last three shots therefore happened between 620.2 (last block with RL/RR/FR intact) and
  639.9, almost certainly on foot. Nothing was sampled between them, so **the order RL → RR → FR cannot be checked
  from this run**. No f1190 dump fired either, because f1190 does not change at a burst (§2).
- As requested, the fallback was done: post-mark-7 driving (4 flats, 639.9–660.7) diffed against post-mark-6 driving (FL flat only,
  477.8–575.6), and against the pre-burst driving.
- Step windows with data: dry asphalt 190–197 + 255–262; grass 262–271; then road until ~345; off-road 345–361
  (grass, then dirt from 356); wet dirt 362–409; wet road 409–452 (skid 443.6–449.0); FL flat 477–491 + 548–575;
  4 flats 639–661.

## 1. Wheel index map — **w0 = FL, w1 = FR, w2 = RL, w3 = RR** (H)

| Evidence | Result |
|---|---|
| Steered flag W+0x1198 & 0x8 | w0 `0x10023a`, w1 `0x100238` have it; w2 `0x100216`, w3 `0x100214` do not → w0/w1 front |
| Steer W+0x12bc | fronts follow the input (±0.524 / ±0.690 rad at full lock); rears fixed at −0.001 / +0.001 (rear toe) |
| Ackermann | steer > 0 (game sign: **left**), e.g. 192.0: w0 0.684, w1 0.520. Steer < 0 (right), e.g. 194.1: w0 −0.524, w1 −0.690. The inner wheel turns more, so w0 is left |
| Lateral load transfer | corr((L0+L2) − (L1+L3), steer 0.25 s earlier) = **−0.88** on the dry step (−0.62 over the whole pre-burst run, n = 842). Turning left moves load onto w1/w3, so they are the right wheels |
| Side bits | W+0x1198 bit 0x2 is set on w0/w2 (left) and clear on w1/w3. W+0x11c0 (f32) = +1.0 on w0/w2 and −1.0 on w1/w3 |
| First burst (FL) | only w0 changed (§2) |
| Id map O+0xc8 | `00 01 02 03 ff…`: game wheel ids 0x1e..0x21 → index 0..3 in this order |

Other bits in W+0x1198: 0x20 on the fronts only, 0x4 on the rears only, 0x10 on all four (so 0x10 is **not** "driven" here, or the car is AWD; G).

## 2. Tyre burst — **W+0x12d0 f32 goes 1.0 → 0.0**, plus W+0x12cc and the R1 parameter block switch (H)

| Offset | Type | Before | After | Notes | Conf. |
|---|---|---|---|---|---|
| **W+0x12d0** | f32 | **1.0000** in all 255 blocks before | **0.0000** in every block after, to the end of the session | Only values ever seen: exactly 1.0 and 0.0. w0: last 1.0 at 451.15, first 0.0 at 477.81 (shot at 474.6). w1/w2/w3: last 1.0 at 620.20, first 0.0 at 639.90. Never reverts. The static work already traced it to the tyre model input TI+0x98 (`research-phase2.md` §B2). Meaning: tyre inflation/integrity, 1 = intact, 0 = flat | **H** (burst marker), M (exact meaning) |
| **W+0x12cc** | f32 | 0.0 | w0 **1.6955**, w1 **1.1647**, w2 **1.5450**, w3 **1.1349**. Constant after the burst | Set once, at the burst. Probably the burst angle or the deflection, not a timer (it is frozen). Use only `!= 0` | M (marker), G (meaning) |
| **W+0xb70..0xb8c** (R1+0x90..0xac) | 8 × f32 | road set `0.1184, 0.30, 0.1184, 0.1184, 2.7475, 1.77, 2.7475, 2.7475` | **flat set `0.1657, 0.42, 0.1657, 0.1657, 3.8465, 2.478, 3.8465, 3.8465`** | Per-wheel tyre/contact parameter set. Same switch on the burst wheel only. There is a third, off-road set (§3) | **H** |
| W+0x88 (R2+0x8) | f32 | 0.011–0.018 (median per wheel and window) | **0.071–0.079** on a flat wheel in contact (w0 FL-flat median 0.0712 / 0.0786; all four 0.0782–0.0788 after mark 7) | 0 when the wheel is out of contact. Probably the contact offset (the rim sits lower). Good as a continuous "flat" magnitude | M |
| W+0x1190 | u64 | — | **no burst bit** | It only toggles 0x1/0x400 (all wheels, while driving), bit 26 0x4000000 on the rears (parked/handbrake), bit 34 on the fronts (brief), and bits 0x8 (fronts) / 0x4 (rears) during the burnout (§4.6). §C's guess (bit 2 or 31 = burst) is **refuted** for tyre bursts | H |
| W+0x1290 radius | f32 | 0.3925 | 0.3925 | Unchanged. ω·r / v_long on the flat FL is 1.004 (median, straight driving) vs 1.003 on FR, so the rolling radius stays the same in the physics | H |

What a flat does to driving (FL flat, gentle driving 553–575): load FL 4255 ± 394 N vs FR 5024 ± 366 N, and RL 5577 vs RR 4281 N.
The flat corner sits low, so load moves diagonally. With all four flat the loads are symmetric again (4447/4437/5064/5162). On the
compact lines grip W+0xbcc stays ≈ 1.0 on a flat, and the flat effect is not visible as a grip number. The steer median stays 0
(keyboard input, so the run cannot show a pull).

## 3. Surface — **material id W+0x128 (R2+0xa8), u32 (ids up to 0x11f); off-road flag W+0x13c** (H)

The compact `mat?` field (W+0x90..0x9d) is **not** the material: W+0x90/0x94/0x98 are continuous floats and W+0x9c
packs flag bytes (0x20/0x22) into a float. The `ground` field (W+0x118) is a collision-instance handle that changes every few
seconds along the road (0x80815, 0x8038b, 0xd002e…). It is not a material either.

| Offset | Type | Meaning | Evidence | Conf. |
|---|---|---|---|---|
| **W+0x128** | u32 (use u16) | **material id** under the wheel; 0 = no contact | Asphalt: 0xad (594 blocks), 0xae (201), plus 0x93, 0x94, 0xa4, 0xa9, 0xaf, 0xf2, 0x114, 0x11f. Grass step (262.4–271): 0x15, 0x30, 0xbf, 0xcc. Off-road before mark 3: 0x2d, 0x5f, 0x16, 0x30. Wet dirt (356–409): 0xb9, 0xbb, 0xbe, 0xc1, 0xc2, 0xcf, 0x3b. Wet road and the flat-tyre drives: 0xad/0xae (+0xf2/0xa4/0x94). Changes per wheel at edges (e.g. 270.9: w1 back on 0xad while the others are still on 0x15; 448.0: w2 on 0x30, it went off the road during the skid) | **H** |
| W+0x120 | u32 | the same id with flags in the high bits (bit 28 set for some grass ids: 0x15, 0x30, 0xbf, 0xcc, 0x2d) | always `W+0x120 & 0xffff == W+0x128` | M |
| **W+0x13c** | u32 0/1 | **soft/off-road surface** = 1 for every grass/dirt id, 0 for every road id | 0 for 0xad/0xae/0x93/0x94/…; 1 for 0x15/0x16/0x2d/0x30/0x3b/0x5f/0xb9/0xbb/0xbe/0xbf/0xc1/0xc2/0xcc/0xcf, with no exception | **H** |
| W+0x124 | u32 | material flags: 0x40 on 0xad/0xae/0xaf/0x93, 0x200/0x201 on 0x94/0xa4, 0 off-road | — | G |
| W+0xb70..0xb8c | 8 × f32 | parameter set follows the surface: road set (0.1184…), **off-road set `0.1405, 0.40, 0.1405, 0.1405, 0.9004, 1.0, 0.9004, 0.9004`** exactly when W+0x13c = 1, flat set (§2) overrides it | — | H |

Grass vs dirt: the ids differ (grass 0x15/0x16/0x30/0xbf/0xcc/0x2d/0x5f, dirt 0xb9/0xbb/0xbe/0xc1/0xc2/0xcf/0x3b),
but W+0x13c and the parameter set are the same for both. So the game only sorts surfaces into "road" and "off-road" for these
parameters. A grass vs dirt distinction needs an id table (the 0x15 vs 0xb9 family split is a start, M).

Wetness and rain: **not found on the wheel**. Road ids (0xad/0xae), parameter set, grip W+0xbcc (exactly 1.000 on the wet steps)
and every raw word were compared between dry road (123–262) and wet road (285–345, 409–452). Nothing separates them except
position, time and wear (W+0xb4/0xd4/0x1244/0x1254/0x1274 = world position, W+0x40 = a counter, W+0xbec = wear). If the game
models wet grip, it does so outside W (G: the road context `*(X+0x2e0)`, §B). Not found: needs another session or static work.

## 4. §B semantics

### 4.1 Load W+0xbbc (f32, N) — **confirmed** (H)
- Sum with all four on the ground: median **19 216 N** (p25 18 709, p75 19 810, n = 1207) vs m·g = 1955 × 9.81 = **19 179 N**.
- Static split: front share 0.453 (median). Braking moves it to 0.66 (median, brake > 0.5), throttle 0.44.
  corr(front share, brake − gas 0.25 s earlier) = +0.56.
- Lateral: load moves to the outer wheels (§1), with about 0.25 s lag after the steering input. |ΔL_left−right| / sum reaches 0.2–0.37
  in hard cornering.
- Out of contact (`on = 0`, 66 samples): load is exactly 0.
- Noise: the 200 ms samples are rough. On a straight above 36 km/h one wheel's load spans p5–p95 2850–6470 N (FL). On a steady road
  stretch the sum is 19 537 ± 1323 N and one wheel ±600–1000 N. That is suspension bounce, aliased at 5 Hz. Low-pass it.
- W+0xbc8 "peak" is a running maximum that is never reset (9670 → 10 153 N over the session). **Useless for FFB.**

### 4.2 v_lat W+0xb90 / v_long W+0xb94 (f32, m/s, wheel frame) — **confirmed, signs fixed** (H)
- Frame: **the wheel's own (steered) frame**. On steered fronts, v_long ≈ v·cos δ and v_lat ≈ v·sin δ: at 197.1 (67 km/h,
  δ = 0.69 rad), v_long FL = 14.4 = 18.6·cos 0.69.
- **v_long > 0 = forward.**
- **v_lat > 0 = to the right.** Turning left (steer > 0), the front v_lat is positive and the rear v_lat is positive
  (the contact patch slides outward). corr(ΔL_left−right, v_lat RL + v_lat RR) = −0.97 on the dry step.
- Slip angle = atan2(v_lat, |v_long|), as `slip_deg` computes it. Distribution (|v_long| > 3 m/s, pre-burst):
  fronts p5/p95 −25…+35° (FL), −35…+26° (FR). This run's player snapped to full lock at speed, so the fronts were far into
  saturation. Rears p5/p95 ±5°, p99 21–23° (slides).
- Straight above 36 km/h (|δ| < 0.005): slip angle p5–p95 −2…+1.6° on the fronts and −3.4…+2.9° on the rears. That is the noise floor.

### 4.3 ω W+0x14 (f32, rad/s) and ω·r ≈ v_long — **confirmed** (H)
ω·r / v_long when rolling straight (|slipk| < 0.1): median **1.010–1.012** on all four, p5 0.98, p95 1.06–1.07 (n ≈ 600–1080).
v_long RL vs the matrix speed: median 1.005. ω > 0 = forward.

### 4.4 slipk W+0xb64 (f32) — **longitudinal slip ratio** (H)
**slipk = clamp((ω·r − v_long) / |v_long|, −1, 10)**. On 4819 samples with |v_long| > 1 m/s the absolute error is median 0.001 and p99 0.034.
- −1 = wheel locked: FL/FR at 443.45, braking with ω = 0 and v_long 4.3.
- +10 = spinning (clamp): RR in the burnout.
- Coasting ≈ −0.04, normal driving p5…p95 −0.05…+0.26, p99 1.1.
- Near standstill (|v_long| ≪ 1) it reads garbage (2.6–6.4 at spawn). Gate it on |v_long| > 1 m/s.

### 4.5 grip W+0xbcc (f32) — **camber term only, not surface or wet** (H)
Median 1.000 everywhere. Fronts p1 0.925, rears ≥ 0.984. corr(grip, |camber W+0xbd0|) = −0.66 (fronts), −0.45 (rears).
It drops to ~0.92 only at full lock (camber/caster up to 0.21 rad). It is **exactly 1.000** on wet dirt, wet road and in the skid.
**Do not use it for surface or grip-loss feel.** Camber W+0xbd0 is the steering-geometry camber (fronts up to 0.24 rad).

### 4.6 The skid (443.6–449.0): a burnout with gas and brake held (H for the data)
The research lines show gas = 1 and brake = 1 together:
- W+0x1190 sets **bit 3 (0x8) on the fronts and bit 2 (0x4) on the rears** for exactly that window (443.6 → 449.0).
  This is GTA's burnout state. Statically, bit 2 multiplies the rear lateral grip by 0.3 (§C), so §C's bit 2 is "burnout/rear grip cut",
  **not** a burst.
- Rears: ω held at 25.5–25.7 rad/s (10 m/s tread) while v_long falls to 0–3 m/s. **slipk 1.4 → 10 (clamped)**. v_lat −3.5 m/s,
  then +3.9 m/s as the tail swings: slip angle up to ~±85°.
- Fronts: v_long 2–4 m/s, ω slightly below it, slipk −0.0…−0.5 (braked), v_lat ±0.4.
- Load stays 4–6 kN per wheel. **Grip W+0xbcc stays 1.00.**
- Tyre wear W+0xbec jumps: RR 0.030 → 0.097 and RL 0.030 → 0.056 in about 5 s.

### 4.7 Other fields
| Offset | Type | Meaning | Conf. |
|---|---|---|---|
| **W+0xbec** (R1+0x10c) | f32 | **tyre wear**, starts ≈ 0, only grows. +~1e-5/s cruising; jumps with wheelspin (off-road 349–357: rears 0.011 → 0.022) and the burnout (RR +0.067). Rears wear faster (RWD) | M |
| Y+0x1428+i `on` / W+0xa0 `hit` | u8 / u32 | contact; on = 0 ⇔ load = 0 | H |
| W+0x84 `depth` | f32 | 0.08–0.19 m in contact, 0 airborne (suspension compression or contact depth) | M |
| W+0x134 `c134` | f32 | −1.0 nearly always (a few values on grass). Not suspension compression | H (useless) |
| W+0x40 | u32 | counter, the same on all wheels (+~22/s while simulated) | M |
| W+0xb4/0xd4/0x1244/0x1254/0x1274 | f32 | world position components | M |
| W+0x11c0..0x1200 | f32 | wheel local frame (W+0x11c0 = ±1 side). The rears' toe terms changed slightly after the 20.8 g frontal impact at 319.2 (G: bent suspension) | G |

## 5. Magnitudes for FFB design (this car, 1955 kg)

| Signal | Typical | Noise (200 ms samples) | At grip loss / events |
|---|---|---|---|
| Load per wheel | static 4.2–5.5 kN (front 45 %) | ±600–1000 N on a smooth road (bounce) | 0 airborne; transfer 20–37 % of the total in hard cornering; braking front share 0.66 |
| Slip angle (fronts) | ±2° straight | p5–p95 ±2° | lateral transfer stops growing past ~5–10° (front force saturated); this run reached 25–43° at full lock |
| Slip angle (rears) | ±3° straight | p5–p95 ±3° | transfer peaks at ~4° (median 0.26 of the total) then falls; slides 10–23°, burnout ±85° |
| slipk | −0.05…+0.26 | ±0.02 when rolling | −1 locked, 1–10 wheelspin (10 = clamp) |
| ω·r / v_long | 1.01 | ±0.04 | — |
| grip W+0xbcc | 1.00 | — | 0.92 at full lock only (camber); never reacts to slip or surface |
| Flat W+0x12d0 | 1.0 | none (exactly 1 or 0) | 0.0 from the burst on |
| Flat depth W+0x88 | 0.011–0.018 | small | 0.071–0.079 on a flat in contact |
| Surface W+0x13c | 0 road | none | 1 on grass/dirt, per wheel, at the edge as it is crossed |

The saturation figures come from load transfer used as a proxy for lateral acceleration, binned by slip angle (n = 7–540 per bin).
That evidence is indirect: **M** for the rears and **G** for the fronts.

## 6. Pass criteria (§D)
- **B confirmed**: load sum ≈ m·g and outer-wheel transfer, v_lat/v_long behave (signs fixed above), ω·r ≈ v_long. slipk is identified.
  grip is a camber term, not surface grip.
- **Surface id confirmed**: W+0x128, plus the off-road flag W+0x13c. Not at the W+0x90..0x9e candidate. Wetness: **not found**.
- **C confirmed for bursts**: W+0x12d0 (1 → 0), W+0x12cc (0 → ≠0) and the R1 parameter set change on the shot wheel only and stay
  changed. W+0x1190 does **not** mark a burst. The exact timing of each shot and the order of the last three are unverifiable (logger off on foot).
  Wheel detach: not tested.

## Ready to implement
1. **Wheel map**: w0 FL, w1 FR, w2 RL, w3 RR (or read W+0x1198 & 0x8 = front, & 0x2 = left).
2. **Flat tyre per wheel**: `W+0x12d0 < 0.5` (f32), as a state; optionally scale a rumble/pull with `W+0x88` (0.015 → 0.078).
3. **Surface per wheel**: `W+0x13c == 1` → off-road texture/rumble; `W+0x128` (u16) → per-material tuning table (road ids 0xad/0xae dominant).
4. **Load per wheel** `W+0xbbc` (low-pass it): weight for self-aligning torque, front-axle load for steering weight, 0 = airborne.
5. **Slip angle** atan2(`W+0xb90`, |`W+0xb94`|) on the fronts (positive = right): self-aligning torque that fades past ~5–10°.
   Rears as a slide/oversteer cue.
6. **Slip ratio** `W+0xb64` (gate on |v_long| > 1 m/s): −1 lock (ABS/lock judder), > 0.3 wheelspin.
7. **Burnout state**: W+0x1190 bit 2 on the rears (and bit 3 on the fronts).

## Still needs another session
- **Wetness/rain**: no wheel field found. Needs a targeted diff of the road context (`*(X+0x2e0)`) dry vs rain, or static work on 0x51d64b0.
- **Order and timing of bursts**: log while the player is on foot (keep polling the last car's W for f32 W+0x12d0/0x12cc, read-only), or shoot from inside the car.
- **Wheel detach** (bit 31 of W+0x1190?): not attempted.
- **Front saturation slip angle**: drive with a real wheel (no full-lock snapping) and steady corners at several speeds. A
  lateral-acceleration source (vehicle matrix/velocity) at ≥ 20 Hz would be better than load transfer at 5 Hz.
- **Grass vs dirt** id families, and whether a flat on off-road uses yet another parameter set.
- W+0x12cc meaning (constant per burst, 1.13–1.70).
