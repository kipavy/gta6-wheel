# Research phase 1.5: steering lock, the steering pipeline, velocity and impacts, tyre pointers (build 1.0.2.1)

Date: 2026-12-14. Read-only static analysis of `%LOCALAPPDATA%\VODKA\cache\images\larp-image-b99f876b74d4a77f.dll`
(same image and conventions as `research-gearbox-link.md`: all addresses are **RVAs**; `.text` file offset = RVA − 0xc00).
No disassembler was installed. A small x86-64 length/operand decoder was written in Node in the session scratchpad
(not in the repo) and used for linear disassembly of whole functions (from `.pdata` bounds). Every instruction quoted
below comes from that output, and the key ones were checked against the raw bytes. Hash names were reversed by brute-force
joaat over candidate words (case-sensitive and lower-case joaat give the same result for these).

Names used (from the earlier research): **V** = CVehicle, **O** = vehicle comp 0x32, **S** = `*(O+0xc0)` (drivetrain sim,
vtable base+0x61fa1c0), **X** = S+0x10, **Y** = S+0x2e30, **G** = gearbox `*(S+0x30d8)`, **H** = `*(G+0x08)`.

## TL;DR

| Field | Where (pointer chain) | Type | Confidence | How to check at runtime |
|---|---|---|---|---|
| **Steering lock** (max wheel angle) | **D+0x08**, with **D = `*(S+0x48)`** (= X+0x38) | f32, expected radians (≈0.5–0.9) | **High** that this is the factor that turns Steering into wheel angle (code below). Medium on the unit | Log `D`, `f32 D+0x08` for 3 cars. Expect ~0.6–0.8 (35–45°). A bus or truck should be similar or larger. Cross-check: with full lock at rest, front `W+0x12bc` ≈ ±D+0x08 (plus toe) |
| Steering used by the sim (this frame) | **Y+0x1b8** = S+0x2fe8 (also X+0x2a0 = S+0x2b0; previous frame S+0x270) | f32, normalised (±1, can go past ±1 with assist) | High | Steer full left/right at rest: ≈ ∓1/±1. Equals `C.Steering − *(O+0xf0)` |
| Desired steering (before rate limiting) | **Y+0x1bc** (= S+0x2fec) | f32 | High (hash "DesiredSteering") | Leads Y+0x1b8 by a few frames on fast stick moves |
| Throttle / brake (for reference) | Y+0x1a8 / Y+0x1ac (S+0x2fd8 / S+0x2fdc) | f32 0..1 | High (hashes "Throttle"/"Brake"; Y+0x1a8 is the gearbox's xmm1) | RT / LT |
| **Applied wheel steer angle** (per wheel) | **W+0x12bc**, W = `*(S+0x2f8 + 8*i)` (= X+0x2e8+8i), i < `*(i32)(S+0x74)` | f32 radians, includes toe, sign-flipped on one side | High | Front wheels move with the stick and shrink at speed. Previous frame at W+0x12c0, toe part at W+0x12c4. `W+0x1198 & 4` is set for steered wheels |
| Steer offset (bias) | `*(O+0xf0)` (copied to Y+0x340) | f32 | Medium (written by 0x5135ca0 itself) | ~0 on a healthy car |
| **Speed-sensitive steering reduction** | function **0x381c290** (leaf). Result stored in the steering processor at **P+0xe4** | f32 factor ≤ 1 | High for the formula, medium-high that the speed argument is forward speed | Log P+0xe4 while accelerating: 1.0 at low speed, falls above P+0x50 m/s |
| Steering processor P | the game object that turns the pad into "Steering". vtable **base+0x6511ec0**, 0xf8 bytes. One of the processors in `*(C0C+0xe0)` (list: `+0x0c` count, `+0x10+8k` entries), where C0C = vehicle comp **0x0c** | object | High | vtable compare |
| **Linear velocity** | **`*(*(V+0x38)+0x28) + 0x80`** (vec3, m/s, world) when `(*(u8)(*(V+0x38)+0x1a) & 0x20) == 0` | 3×f32 | Medium-high | Compare its length with the matrix-derived speed |
| **Angular velocity** | same base **+0x90** | 3×f32 rad/s, world | Medium-high | Spin the car on the handbrake: z ≈ yaw rate |
| Mass | **not found statically** | – | – | Runtime float scan of D, H and the physics object (§1c) |
| Collision event | **not found** (not searched in depth) | – | – | Use Δv of the velocity above (§3) |

Bypassing the speed reduction: patch **base+0x381c290** from `c5 fa` to **`eb 41`** (a `jmp` to 0x381c2d3, which returns 1.0).
It is the only caller-visible speed factor in the pad path (§2c).

---

## 1. Handling data: the steering lock and the struct D

### 1a. D is the per-model "steering/handling" block, at S+0x48
`0x2c6290` builds the sim context X (rcx = V, r14 = X). It looks D up in vehicle comp **0x17** (`0x4fe37f0`, POOLS+0x170/0x178)
through a hash map keyed by the type id `*(u32)(*(base+0x6dc9bc0)+0x68)`, then stores it:
```
2c633a e8 b1 d4 d1 04        call 4fe37f0            ; r13 = comp 0x17 of the vehicle handle
2c634c 4d 89 6e 08           mov [r14+0x8], r13
2c63d6 4d 8b 45 38           mov r8, [r13+0x38]       ; buckets; key = [[0x6dc9bc0]+0x68]
2c6460 4c 8b 0c c1           mov r9, [rcx+rax*8]      ; found value (comp+0x28 table)
2c6469 4d 89 4e 38           mov [r14+0x38], r9       ; X+0x38 = D      (S+0x48)
```
Other X fields from the same function: X+0x00 = V, X+0x10 = O (comp 0x32), X+0x18 = comp 0x12 (engine holder: E = `*(+0xf0)`),
X+0x20 = comp 0x10 (gearbox holder: G = comp+0x10), X+0x30 = `*(V+0x38)` (physics instance), X+0x44/0x48 = dt,
X+0x64 = wheel count (`*(O+0x94)`), X+0x240 = previous controls, X+0x280 = current controls (64 bytes, §2a).

### 1b. D+0x08 multiplies the steering into the wheel angle
`0x5135ca0` (called by `0x5135770` with xmm1 = Y+0x1b8 Steering, xmm2 = Y+0x1c0, xmm3 = Y+0x340 offset) does the same
comp-0x17 lookup (r12 = D), then:
```
5135e02 c5 ba 58 c6              vaddss xmm0, xmm8, xmm6     ; Steering + offset
5135e37 c4 c1 7a 10 4c 24 08     vmovss xmm1, [r12+0x8]      ; D+0x08
5135e3e c5 72 59 c8              vmulss xmm9, xmm1, xmm0     ; wheel angle = lock * (Steering + offset)
5136053 c4 c1 7a 10 44 24 08     vmovss xmm0, [r12+0x8]
513605a c5 fa 58 d0              vaddss xmm2, xmm0, xmm0     ; ±2*lock used as bounds on the result
```
Then, for each wheel W in `O+0x98` (count `O+0x94`) with `W+0x1198 & 4`, it calls `0x5136380(W, angle)`, which writes the
wheel's angle (§2d). D is also read by the steering processor's smoother (`0x5138df0`: `test [D+0x208],0x20`,
`vmulss xmm0,[D+rax*8+0x14]`) and by the drivetrain (`0x5192470`: `[D+0xec]` 8 bytes; `0x26fb23`: `[D+0x208]`). Known D
fields: **+0x08 steering lock**, +0x14/+0x1c (smoothing rates, by direction), +0x2c (a per-wheel steer parameter), +0xec,
+0x208 (u32 flags).

**Unit:** not proven statically. GTA V's `fSteeringLock` is stored in radians after load. Expect ~0.6–0.8 here. If you
see 30–60, it is degrees.

### 1c. H (G+0x08) is not the full handling, and mass was not found
H is the block the gearbox reads (`0x5199c60`): +0x20, +0x3c, +0x4c..+0x5c, +0x64..+0x78 (shift/rev parameters),
+0xc8 (a pointer), +0xd0 (u16), and the mod's +0xc0 (gear count) and +0xf0 (flags). Nothing in the steering or wheel code
reads H, so **the steering lock is not in H**. D and H may still be the same object. Check this at runtime (`D == H`?).

The game's reflection tables are in `.rdata` around 0x6c39000–0x6c3d700. Records are 0x2c bytes:
`{u32 joaat(name, case-sensitive), u8 type (7 = f32, 0x14 = vec3), 00 01 00, ff ff, defaults…}`. They contain the
classic names, for example `fMass` @0x6c399e3 (first of its table, followed by `fInitialDragCoeff` @0x6c39a0f), `fSteeringLock` @0x6c3a8ff,
`fDriveBiasFront`, `fBrakeForce`, `fHandBrakeForce`, `fLowSpeedTractionLossMult`, `fSuspension*`, `fAntiRollBarForce`,
`fEngineInertia`, `fOilVolume`. Small structs have a header with u32 member offsets: for example 0x6c3a640 is hash 0xec2715cd,
size 0x20, offsets 0,4,…,0x1c. **The large tables have no offset list I could decode, so the static data gives no mass
offset.** No code references these hashes as immediates.

**Runtime check for mass (and to confirm D+0x08):** for a city car, a bus or truck, and a sports car, log
`D`, `H`, `P = *(*(V+0x38)+0x28)` and every f32 in `D+0..0x300`, `H+0..0x200` and `P+0..0x200` that lies in [500, 40000]
(mass candidates), along with any value v where 1/v is also present (inverse mass). The right offset gives ~1200–1800 for the car,
≥ 8000 for the bus and ~1200–1600 for the sports car, and is the same offset for all three. Also log `D+0x08` (lock). A one-shot dump on
`car found` is enough.

## 2. Steering pipeline: pad → "Steering" → controls struct → wheels

### 2a. The per-frame controls struct C (64 bytes)
`0x518c6f0` (per-vehicle update) zeroes C at `rsp+0x50` (`0x518cca0`) and fills it via `0x2c1830` → **`0x5047db0`**
(rcx = V, rsi = vehicle comp **0x0c**, a hash-keyed value store, r8 = O). Values come out of comp 0x0c by key (getter
`0x4ec2da0` + `0x4ec2d90`):

| C offset | key (joaat) | name | → Y offset |
|---|---|---|---|
| +0x10 | 0xea0151dc | **Throttle** (`0x4ec2d60`) | Y+0x1a8 |
| +0x14 | 0x0e83633c | **Brake** (`0x4ec2f00`) | Y+0x1ac |
| +0x18 | 0x72510704 | ? (likely handbrake) | Y+0x1b0 |
| +0x1c | – | computed by `0x5048810(O)` | Y+0x1b4 |
| +0x20 | 0x74d5e091 | **Steering** − `*(O+0xf0)` | **Y+0x1b8** |
| +0x24 | 0x2f9d3562 | **DesiredSteering** | Y+0x1bc |
| +0x28 | 0xcf46bc1a | ? (steering-related, also kept by the processor at P+0xdc) | Y+0x1c0 |
| +0x38 | 0x6c30709d | **Burnout** | Y+0x1d0 |

```
5048000 49 b8 00 00 00 00 91 e0 d5 74   mov r8, 0x74d5e091<<32     ; "Steering"
5048013 e8 88 ad e7 ff                  call 4ec2da0
5048024 c5 fa 5c c6                     vsubss xmm0, xmm0, xmm6     ; xmm6 = [O+0xf0]
504803d c4 c1 7a 11 45 20               vmovss [r13+0x20], xmm0     ; C+0x20
```
C goes `0x2c47a0` → `0x3cf4550` → `0x6ad5e0` → `0x2c6290`, which copies X+0x280 → X+0x240 (previous) and C → X+0x280
(`2c7512..2c754c`). Then `0x5191270` copies X+0x280..0x2bf → Y+0x198..0x1d7 (`51912a8 vmovdq [rdx+0x1b8],ymm1`,
`51912b0 vmovps [rdx+0x198],ymm0`). The throttle at Y+0x1a8 is exactly what the gearbox hook already receives in xmm1
(`26fbd2 vmovss xmm1,[rdi+0x1a8]` before `call 5198890`), which confirms the whole chain.

### 2b. Who writes "Steering": the steering processor P
`0x3d1ee50` attaches per-key processors to comp 0x0c (list at `comp+0xe0`). For "Steering" it allocates 0xf8 bytes and
calls the ctor **`0x381aef0`**, which sets **vtable base+0x6511ec0**. Its update is vtable slot 4 = **`0x381b130`**:
1. Raw pad steer: `0x381bd70` → `0x381c2e0` (reads the mapped pad axis through `0x501bda0/0x501bc50/0x501bc80`, with
   angle zones `P+0x64..0x70` × π/180) → `0x381c5f0` (response curve).
2. Additive terms: `0x8ef090` (only when attached to something: a trailer or tow?), and a zone list at P+0x9c/+0xa0 gated
   by `|v|² ≥ P+0xd0²`.
3. **Speed scale**: `0x381be70` → **`0x381c290(P+0x10, speed)`**, result × optional `P+0x58`, stored at **P+0xe4**, and the
   target is multiplied by it (`381bfca vmovss [rdi+0xe4],xmm6; 381bfd2 vmulss xmm0,xmm6,[rsi]`).
4. Clamp range for "Steering" set to ±max(1, P+0xe4) (`381b653 vmaxss xmm6,xmm0,[1.0]`, then `call 3d20140` twice).
5. Smoothing/rate limit: `0x5138df0` (current P+0xd8, target, rate P+0xe0, D+0x14/+0x1c rates, D+0x208 flag), then
   `0x381bff0` (twice: Steering and the 0xcf46bc1a value).
6. Written back to the "Steering" key (`0x5299a50`, flags 0x400).

P fields: +0x08 owner (comp 0x0c), +0xd4 scaled target, **+0xd8 current Steering**, +0xdc 0xcf46bc1a value, +0xe0 rate,
**+0xe4 speed factor**, +0x48/+0x4c/+0x50/+0x54 speed-curve tuning (below), +0x58 extra multiplier.

### 2c. The speed reduction (the "full lock is not full lock at speed" effect)
`0x381c290` is a 0x4c-byte leaf (rcx = P+0x10, xmm1 = speed):
```
381c290 c5 fa 10 41 40     vmovss xmm0,[rcx+0x40]        ; v0 = P+0x50 (start speed)
381c295 c5 f8 2e c8        vcomiss xmm1,xmm0
381c299 76 38              jbe 381c2d3                   ; speed <= v0 → return 1.0
381c2a3 c5 fa 10 69 44     vmovss xmm5,[rcx+0x44]        ; v1 = P+0x54 (end speed)
381c2a8 c5 fa 10 61 38     vmovss xmm4,[rcx+0x38]        ; a  = P+0x48
381c2ad c5 ea 5e 59 3c     vdivss xmm3,xmm2(1.0),[rcx+0x3c] ; 1/f, f = P+0x4c (fraction kept at v1)
...                         return a / (1 + (1/f − 1)·(speed − v0)/(v1 − v0))
381c2d3 c5 fa 10 05 ..     vmovss xmm0,[1.0] ; ret
```
So the factor is 1 up to v0, then falls hyperbolically to a·f at v1. xmm1 is `dot(velocity, comp1+0x50)` (`381b316
vmulps xmm0,xmm8,[rbx+0x50]` + hadd, rbx = vehicle comp 0x01, xmm8 = `0x4e409c0` ground-relative velocity), which is the
signed forward speed in m/s (medium-high confidence on the axis).

**Bypass:** at base+0x381c290, replace `c5 fa` with **`eb 41`** (jmp to 0x381c2d3 → returns 1.0). This is global, but this
processor only exists for driver-input vehicles. Alternatively patch P+0x4c = 1.0 (and P+0x48 = 1.0) on the player's processor only.
Separately, the wheel itself has a constant slew-rate limit (`0x5136310` returns a per-mode rad/s × frame dt `[0xabbef4c]`,
applied in `0x5135ca0`). Leave it alone unless 1:1 feels laggy.

### 2d. Where the angle lands on the wheel
`0x5136380(W, xmm1 = angle)`:
```
51363a3 c5 f9 6e 81 bc 12 00 00   vmovd xmm0,[rcx+0x12bc]
51363ab c5 f9 7e 81 c0 12 00 00   vmovd [rcx+0x12c0],xmm0      ; previous angle
5136662 c5 fa 58 82 a0 01 00 00   vaddss xmm0,xmm0,[rdx+0x1a0]  ; + toe (wheel model data)
5136670 ...                       negated if W+0x1198 & 2; rear-steer multiplier W+0x1300 if & 8
5136699 c5 fa 11 81 c4 12 00 00   vmovss [rcx+0x12c4],xmm0
51366a1 c5 fa 11 89 bc 12 00 00   vmovss [rcx+0x12bc],xmm1      ; applied wheel angle (rad)
```

### 2e. What this means for the mod
- **Per-vehicle wheel-lock mapping now:** `lock_rad = D+0x08`. Map physical wheel degrees to Steering = wheel_rad / lock_rad. With
  the speed scale bypassed, full pad deflection gives ±lock at every speed.
- **1:1 later:** the cleanest single point is the entry of **`0x5135ca0`** (xmm1 = Steering, xmm3 = offset): set
  xmm1 = wheel_rad / D+0x08 − xmm3 for the player's O (rcx == player's O). This skips the pad curve, the speed scale and the
  smoothing for the player's car only. The wheel slew limit still applies. A less invasive alternative is to write Y+0x1b8 just
  before `0x5135770` runs, but there is no hook point for that yet.
- Log for tuning: Y+0x1b8, P+0xe4, front W+0x12bc, speed.

## 3. Impacts and velocity

- **Velocity getter `0x4e40a00`** (rcx = vehicle comp 0x01; `[rcx+8]&~0xf` = V):
  ```
  4e40a35 48 8b 58 38            mov rbx,[rax+0x38]        ; phys = *(V+0x38)   (also X+0x30)
  4e40aa0 0f b6 43 1a            movzx eax,byte [rbx+0x1a]
  4e40aa4 a8 20 / 75 28          test al,0x20 / jne packed  ; bit 0x20: compressed path
  4e40aa8 48 8b 43 28            mov rax,[rbx+0x28]        ; P = *(phys+0x28)
  4e40ab5 c5 f8 28 80 80 00 00 00 vmovaps xmm0,[rax+0x80]  ; linear velocity
  ```
  **Angular velocity:** the sibling `0x4fe4920` is identical but reads `[rax+0x90]` (`4fe49c9`). `0x2c6290` calls the two
  back to back and rotates them into the sim (X+0x100 / X+0x110).
- **Recommendation:** in the 16 ms sampler, read `P+0x80` (and `P+0x90`) when `(*(u8)(phys+0x1a) & 0x20) == 0`. Otherwise, or if P
  is null, fall back to matrix deltas. Impact = |Δv|/dt above what driving can produce (say > 30 m/s², or a jump in yaw rate
  > 3 rad/s within one sample). Direction = Δv projected on the matrix rows at V+0x40 (right/forward). Δv from the physics
  velocity is far cleaner than double-differentiated positions.
- I did not find a collision or damage event worth hooking in the time available. None of the functions read here take an
  impulse.

## 4. Phase 2 pointers (tyres)
- Wheels: `W_i = *(S+0x2f8+8i)` (X+0x2e8; also `O+0x98` list), count `*(i32)(S+0x74)`. Per wheel: W+0x1198 flags (4 = steered,
  2 = side, 8 = rear steer, 0x10 = driven/active in the drivetrain loop), W+0x1180 → wheel tuning (+0x3c, +0x64),
  W+0x1188 → material/surface (+0x8 f32 > 0 tested), W+0x1290 (summed by the drivetrain per wheel: radius or speed), W+0x11b4,
  W+0x12bc..0x12c4 steer, W+0x1300.
- Per-wheel dynamic state in Y: `*(Y+0x1110+8i)` (the drivetrain adds `[r14+0x84]`, `[r8+0xdc]` > 0 is tested) and
  `*(Y+0x1270+8i)`. `0x4ebd120(Y, i)` returns a per-wheel contact record with a vec4 at +0x60 (contact velocity?).
  Slip, load and lateral force are most likely in `*(Y+0x1110+8i)`: dump 0x200 bytes of it while cornering to find them.

## 5. Suggested one-shot runtime log (on `car found`, for 3 vehicles)
```
D = u64(S+0x48); H = u64(G+0x08); phys = u64(V+0x38); P = u64(phys+0x28)
log "hd: D={D:#x} H={H:#x} same={D==H} lock={f32(D+8)} D+0x14={..} D+0x1c={..} D+0x2c={..} flags208={u32(D+0x208):#x}"
log "mass?: D[...] H[...] P[...]"  (offsets with f32 in [500,40000])
every 16 ms while driving: steer=f32(S+0x2fe8) desired=f32(S+0x2fec) w0=f32(W0+0x12bc) w1=f32(W1+0x12bc)
                           v=f32x3(P+0x80) w=f32x3(P+0x90) (only if u8(phys+0x1a)&0x20==0)
find P: list=u64(C0C+0xe0); for k<u32(list+0xc): p=u64(list+0x10+8k); if u64(p)==base+0x6511ec0 → log f32(p+0xe4), p+0x48..0x54
```
Pass if: lock is ~0.6–0.8 and shared by the same model; |W0+0x12bc| ≈ lock·|steer| at rest; P+0xe4 falls with speed and
the front wheel angle falls with it; |P+0x80| matches the matrix speed within a few %.
