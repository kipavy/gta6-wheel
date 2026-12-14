# Research phase 2: 1:1 steering hook, tyre/surface data, tyre damage (build 1.0.2.1)

Date: 2026-12-14. This is read-only static analysis of `%LOCALAPPDATA%\VODKA\cache\images\larp-image-b99f876b74d4a77f.dll`.
The file is still present after today's VODKA update (mtime 10:36, SHA-256 `3345a190…aa646898`). It is the same build:
the bytes at 0x381c290 (`c5 fa 10 41 40 c5 f8 2e c8 76 38`), 0x5199c60 (`41 57 41 56 41 55 41 54 …`) and 0x5135ca0 match
the earlier notes. All addresses are **RVAs** and `.text` file offset = RVA − 0xc00. I used the scratchpad Node decoder
(dis.js) and wrote a few new helper scripts next to it (fd.js, st.js, co.js, ds.js). Nothing was installed and the repo was not touched.

Names (same as research-phase15.md): **V** = CVehicle, **O** = vehicle comp 0x32, **S** = `*(O+0xc0)`, **X** = S+0x10,
**Y** = S+0x2e30, **D** = `*(S+0x48)` (handling, D+0x08 = lock in rad, confirmed in game), **W_i** = `*(*(O+0x98)+8i)` =
`*(S+0x2f8+8i)`. New names: **T** = `*(W+0x1188)`, **R1** = W+0xae0, **R2** = W+0x80 (all explained in §2).

Confidence: **H** = the decoded code shows it. **M** = consistent use in 2+ places, meaning inferred. **G** = guess.

---

## TL;DR

| Topic | Result | Conf. |
|---|---|---|
| Hook point | **Entry of 0x5135ca0** (`SetSteerAngles(O, steer, steer2, offset, mode, wheelVel*)`), with the existing `hook_entry`. Prologue `41 57 41 56 41 55 41 54` (same 8 bytes as the gearbox hook), no RIP-relative operands, no branch into it | H |
| Player test | `regs.rcx == PLAYER_O`, where PLAYER_O = the comp-0x32 address `drivetrain_of` already computes (`Drivetrain.comp`) | H |
| Override | write saved **xmm1 = θ_target / lock** and **xmm3 = 0**. Pre-slew wheel angle = `D+0x08 · (xmm1 + xmm3)` = θ_target. Only when `mode ∈ {1,2}` (5th arg) | H |
| Slew limit | inside 0x5135ca0, **after** the hook: \|Δangle\| ≤ 10 rad/s · dt in mode 1 (if `O+0x182 & 1`), unlimited in modes 2/3 | H |
| Thread | called from the drivetrain-sim vfunc 0x51332f0 (S vtable slot 3), the same function that runs the gearbox hook, just before it (0x5133b62, gearbox path at 0x5133c58). So the hook is on the physics/sim thread and must be lock-free (atomics only) | H |
| Writing Y+0x1b8 instead | worse: `0x5191270` overwrites it each frame from X+0x2a0, and the assist adds Y+0x340 afterwards. No suitable hook point exists | H |
| Wheel object layout | W = { spin body T at +0 (T = W by default), contact records at +0x80/+0x140/+0x200/+0x2c0 (R2 = W+0x80), tyre state R1 at +0xae0, config/flags at +0x1160..0x13d0 }. Y's per-wheel arrays point **into W**: Y+0x1110[i] = W+0xae0, Y+0x11c0[i] = W+0x80, Y+0x1270[i] = *(W+0x1188) | H |
| Wheel spin | **T+0x14 = W+0x14** f32 rad/s. Radius **W+0x1290** f32 m | M-H |
| On ground | **u8 Y+0x1428+i** (= W+0xa0 ≠ 0 && W+0x84 > 0, cleared again if the contact normal is 0) | H for the formula, M for the meaning |
| Tyre load | **R1+0xdc = W+0xbbc** f32 (≥ 0, gates braking and the tyre model); peak **W+0xbc8** | M |
| Contact-patch velocity | **R1+0xb0/+0xb4 = W+0xb90/W+0xb94** f32 (lateral, longitudinal) m/s, relative to the ground. Slip angle ≈ atan2(v_lat, \|v_long\|), slip ratio ≈ (ω·r − v_long)/\|v_long\| | M-H |
| Grip / surface | per-wheel grip multiplier **W+0xbcc** (= tyre-input +0x90) and camber **W+0xbd0**. The surface **material id was not found** statically. Best candidate: the packed bitfield at contact record +0x10..+0x1c (**W+0x90..0x9c**), G | M / G |
| Lateral/longitudinal tyre force | computed by the tyre model 0x4ea9610 into **stack** buffers (0x24f83f0 drivetrain solver). Not persisted on W, so it cannot be read. Derive it from load × slip, or read R1 | H (that it is not stored) |
| Damage flags | `u64 W+0x1190`: **bit 31** → wheel skipped by brake/drive torque and a gameplay check refuses rear wheels with it (wheel missing/burst, G); **bit 2** → lateral grip × 0.3 (flat/burst, G); **bit 29** set by 0x2113610. Tyre health float: not found on W; the audio wheel object carries "TyreHealth" at +0xaac | M / G |

---

## A. 1:1 steering

### A1. Prologue of 0x5135ca0 (hook here)
```
5135ca0 41 57                 push r15
5135ca2 41 56                 push r14
5135ca4 41 55                 push r13
5135ca6 41 54                 push r12          <- first 8 bytes: whole instructions, position independent
5135ca8 56 57 55 53           push rsi/rdi/rbp/rbx
5135cac 48 81 ec 28 01 00 00  sub rsp,0x128
5135cb3 c5 78 29 bc 24 10 01 00 00   vmovaps [rsp+0x110],xmm15   (… xmm6–15 saved)
```
- **Prologue for `hook_entry`: `[0x41,0x57,0x41,0x56,0x41,0x55,0x41,0x54]`**. These are the same 8 bytes as `UPDATE_PROLOGUE`, so
  the thunk relocation is identical. There are no RIP-relative operands in the first 0x6d bytes (the first is `5135d3a mov rcx,[rip+…]`
  → 0x6dc9bc0). A scan of every E8/E9 rel32 in `.text` finds no branch to 0x5135ca1..0x5135ca7.
- The caller 0x5135770 has the same pattern: `41 57 41 56 41 55 41 54 56 57 55 53 48 81 ec c8 02 00 00`. It is not recommended (§A4).

### A2. Calling convention (decoded at both direct call sites)
Live sim path, 0x5135770 (rcx = X → rdi, rdx = Y → rsi):
```
5135ab2 c5 fa 10 9e 40 03 00 00   vmovss xmm3,[rsi+0x340]     ; Y+0x340 steering-assist offset
5135aba c5 fa 10 8e b8 01 00 00   vmovss xmm1,[rsi+0x1b8]     ; Y+0x1b8 Steering (normalised)
5135ac2 c5 fa 10 96 c0 01 00 00   vmovss xmm2,[rsi+0x1c0]     ; Y+0x1c0 second steer value (0xcf46bc1a)
5135aca 48 8b 4f 10               mov rcx,[rdi+0x10]          ; X+0x10 = O
5135ace 8b 86 cc 01 00 00         mov eax,[rsi+0x1cc]         ; Y+0x1cc = controls C+0x34 "mode"
5135ad4 48 8d 94 24 00 01 00 00   lea rdx,[rsp+0x100]         ; per-wheel vec4[] (local wheel velocities)
5135adc 48 89 54 24 28            mov [rsp+0x28],rdx          ; 6th arg
5135ae1 89 44 24 20               mov [rsp+0x20],eax          ; 5th arg (mode)
5135ae5 e8 b6 01 00 00            call 5135ca0
```
Inside 0x5135ca0: `5135d0d mov rax,[rcx+8]; and rax,~0xf; mov ecx,[rax+0x9c]` (V handle from O), `[rsi+0x94]` wheel count,
`[rsi+0x98]` wheel list, so **rcx = O** (comp 0x32). The registers:

| Reg | Meaning | Evidence |
|---|---|---|
| rcx | **O** (comp 0x32). The same pointer the link already gets as `Drivetrain.comp` | above |
| xmm1 | Steering (Y+0x1b8), copied to xmm8 | `5135d1c vmovdqa xmm8,xmm1` |
| xmm2 | second steer (Y+0x1c0), copied to xmm7. Only used for vehicles with `D+0x208 & 0x40` (blend per wheel by W+0x11b4; G: 4-wheel steer) | `5135e42 vaddss xmm0,xmm6,xmm7`, `513626b…` |
| xmm3 | assist offset (Y+0x340), copied to xmm6 | `5135d14 vmovaps xmm6,xmm3` |
| [entry rsp+0x28] | u32 mode (0 = caster/free, 1/2 = driven, 3 = direct set) | `5135de2 mov ebp,[rsp+0x190]` (0x190 = 0x128+0x40+0x28) |
| [entry rsp+0x30] | ptr to vec4 per wheel (stride 0x10) | `5135e06 mov r15,[rsp+0x198]` |

The core:
```
5135e02 c5 ba 58 c6              vaddss xmm0,xmm8,xmm6            ; steer + offset
5135e37 c4 c1 7a 10 4c 24 08     vmovss xmm1,[r12+0x8]            ; D+0x08 lock
5135e3e c5 72 59 c8              vmulss xmm9,xmm1,xmm0            ; target angle (rad), used for every steered wheel
5135f07 48 8b 83 98 11 00 00     mov rax,[rbx+0x1198] ; 5135f0e a8 08 test al,8 ; jne steered   (else angle 0)
```
At exit, `51361d7 vmovd [rsi+0xf0],xmm0` writes **O+0xf0 = xmm3 (offset) in modes 1/2, otherwise 0**. Next frame,
`0x5191270` copies `Y+0x340 = O+0xf0` (`51912ed vmovss xmm0,[rax+0xf0]; 51912f5 vmovss [rsi+0x340],xmm0`) and the
controls code does `C+0x20 = Steering − O+0xf0`. So the "offset" is the steering assist (0x5138af0 integrates it and writes Y+0x340,
`5138cb3 vmovss [rdi+0x340],xmm0`).

**Correction to phase 1.5:** the steered-wheel flag is **W+0x1198 & 0x8**, not 0x4. Evidence: `5135f0e test al,8` (else `5136380(W, 0)`),
`5136380: 513667b test al,8 → vmulss xmm2,xmm1,[rcx+0x1300]` (per-wheel steer ratio W+0x1300, initialised to 1.0 by the W
ctor, `5f0af0 vmovaps [rsi+0x1300],xmm6(1.0)`), and `5138bd8 test byte [rdx+0x1198],8` (assist averages steered wheels).
Bits 0x1/0x2 are side bits (0x2 negates toe, `513666a`; 0x1 gives ±1 in `51d65ae bt [W+0x1198],0; sbb; or 1`), 0x4 is a toe/camber
term (`51364a6`), and 0x10 marks a driven wheel.

### A3. Slew limit, clamps and what still applies after the override (per wheel, inside 0x5135ca0)
```
5135ff4 8a 8e 82 01 00 00      mov cl,[rsi+0x182]            ; O+0x182
5135ffa 89 ea                  mov edx,ebp                   ; mode
513600e e8 fd 02 00 00         call 5136310                  ; rate (rad/s)
513601b c5 fa 59 05 29 8f a8 05 vmulss xmm0,xmm0,[abbef4c]    ; × frame dt  -> max step
5136013 c5 fa 10 93 c4 12 00 00 vmovss xmm2,[rbx+0x12c4]      ; previous steer part of this wheel
513602b c5 c2 5c ca             vsubss xmm1,xmm7,xmm2         ; Δ
5136035 c5 e2 5d c0             vminss xmm0,xmm3(|Δ|),xmm0    ; |Δ| clamped
513604e c4 e2 79 a9 ca          vfmadd213ss xmm1,xmm0,xmm2    ; new = prev + sign·min
5136053..5136074                                              ; then clamp to [-2·lock, +2·lock] (consts -2.0 @614f804)
513608e e8 ed 02 00 00          call 5136380                  ; W+0x12bc/0x12c0/0x12c4 written
```
0x5136310 (rate): `cmp edx,3; not cl; sete al; or al,cl; test al,1; jne → FLT_MAX` (mode 3, or `O+0x182` bit 0 clear, means no limit).
Mode 0 is speed-based. Mode 2 → FLT_MAX. **Otherwise (mode 1) → 10.0 rad/s** (`513632f vmovss xmm0,[6159bd0] = 10.0`).
So the **hook runs before the slew limit**. 10 rad/s at the road wheel is ~573°/s, or ~8600°/s at the rim with a 15:1 ratio,
so it never limits a human. Leave it alone.

These still apply after the override, and should: Ackermann split of inner/outer wheels when `D+0x2c ≠ 0` (5135f7e..513609f),
the per-wheel multiplier `clamp(*(*(W+0xc00)+0x18), 0, 2)` (5135fc4..5135feb, G: damaged suspension/steering), the per-wheel ratio W+0x1300,
toe, and the ±2·lock clamp.

### A4. Who calls 0x5135ca0, and why not hook 0x5135770 or write Y+0x1b8
- 0x5135ae5 in 0x5135770 ← 0x5133b62 in **0x51332f0** (live sim, vtable 0x61fa1c0 slot 3), and also ← 0x51908c4 (0x5190540)
  and 0x5eb4157 (0x5eb4010), the stack prediction sims. Their `[X+0x10]` is the vehicle's O, so the hook also steers the prediction
  sims consistently. That is desirable.
- 0x518d5d9 in 0x518d3c0 (via 0x518cd40 ← 0x518c7d0, a per-vehicle path without S: rcx = O, xmm1 = C+0x20, xmm2 = C+0x28,
  xmm3 = 0, mode = C+0x34). The same hook covers it.
- 0x121ddc0 in 0x121dd20 (mode **3**, a direct "set angle" path). **Do not override mode 3.**
- Writing Y+0x1b8 from another hook fails: `0x5191270` copies X+0x280..0x2bf → Y+0x198..0x1d7 at the start of each step
  (`51912a8 vmovdqu [rdx+0x1b8],ymm1`), and the gearbox hook runs *after* 0x5135770 in 0x51332f0 (0x5133c58 > 0x5133b62).
  Using xmm1 at 0x5135ca0 also bypasses the pad curve, the speed scale, the smoother and the assist offset in one place.

### A5. Recommended implementation (fits `gearbox/hook.rs`)
```rust
pub(crate) const STEER_SET: usize = 0x0513_5ca0;
pub(crate) const STEER_SET_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
static PLAYER_O: AtomicU64;          // Drivetrain.comp from the link poller, 0 = none
static STEER_TARGET: AtomicU32;      // f32 bits: road-wheel angle θ (rad); NaN = no override
static STEER_LOCK: AtomicU32;        // f32 bits: D+0x08 for the player's car (already read by vehicle.rs)

unsafe extern "C" fn steer_set(regs: *mut Regs) {
    let r = unsafe { &*regs };
    if r.rcx != PLAYER_O.load(Relaxed) || r.rcx == 0 { return; }
    let entry_rsp = unsafe { (regs as *const u8).add(0x40) };          // = &regs.ret
    let mode = unsafe { (entry_rsp.add(0x28) as *const u32).read_unaligned() };
    if mode != 1 && mode != 2 { return; }                              // 0 = caster, 3 = scripted direct set
    let (theta, lock) = (f32::from_bits(STEER_TARGET.load(Relaxed)), f32::from_bits(STEER_LOCK.load(Relaxed)));
    if !theta.is_finite() || !(0.2..1.6).contains(&lock) { return; }
    unsafe { set_saved_xmm_f32(regs, 1, (theta / lock).clamp(-2.0, 2.0)); set_saved_xmm_f32(regs, 3, 0.0); }
}
// new helper next to saved_xmm_f32: writes ((regs as *mut u8).sub(0x68).add(0x10*n) as *mut f32)
// (the thunk restores xmm0-5 from exactly that slot: `movdqu xmmN,[rsp+0x20+0x10N]`)
```
- θ_target = physical wheel angle × (lock / (wheel_range/2)), or a real 1:1 ratio. The game then applies θ exactly,
  plus Ackermann and toe. At speed it will be much more than a pad allows (the pad path is scaled by P+0xe4), which is the point of 1:1.
- Cost per call: 1 load and 1 compare for non-player vehicles. All vehicles' calls go through the thunk (≈ the gearbox hook's cost).
- Count the calls per second (relaxed atomics) the first time to learn how many times per frame it runs (prediction sims add calls).
- Also log `mode` and `O+0x182` once per car.

## B. Wheel object, tyre and surface data

### B1. How Y's per-wheel arrays map onto W (the key result)
`0x5191270` (step setup) for each wheel, r12 = W:
```
51913b6 49 8b 9c 24 88 11 00 00   mov rbx,[r12+0x1188]             ; T
51913be 4d 8d b4 24 e0 0a 00 00   lea r14,[r12+0xae0]              ; R1
5191440 49 8d 84 24 80 00 00 00   lea rax,[r12+0x80]               ; R2
5191448 4e 89 b4 fe 10 11 00 00   mov [rsi+r15*8+0x1110],r14       ; Y+0x1110[i] = W+0xae0
5191450 4a 89 84 fe c0 11 00 00   mov [rsi+r15*8+0x11c0],rax       ; Y+0x11c0[i] = W+0x80
5191458 4a 89 9c fe 70 12 00 00   mov [rsi+r15*8+0x1270],rbx       ; Y+0x1270[i] = *(W+0x1188)
5191460 c4 c1 7a 10 84 24 84 00 00 00  vmovss xmm0,[r12+0x84]
519146a c4 a1 7a 11 84 be 78 13 00 00  vmovss [rsi+r15*4+0x1378],xmm0  ; Y+0x1378[i] = W+0x84
5191480 41 83 bc 24 a0 00 00 00 00     cmp dword [r12+0xa0],0 ; setne al
519148c c4 c1 78 2e c0                  vcomiss xmm0(W+0x84),xmm8(0) ; seta cl ; and cl,al
5191496 42 88 8c 3e 28 14 00 00         mov [rsi+r15+0x1428],cl         ; Y+0x1428[i] in-contact
```
And 0x5136850 later clears it if the contact normal X+0x470+0x50i is zero (`5136e7f vcmpeqps …; 5136e98 and [r13+rsi+0x1428],al`).

The W constructor is **0x5f0840** (called once, from 0x5330232). It calls `d993b0(W)` (spin body at +0), `603d80(W+0x80)`
(4 contact records), `d96dd0(W+0xae0)` (tyre state), and sets **`W+0x1188 = W`** (`5f09b9 48 89 b6 88 11 00 00 mov [rsi+0x1188],rsi`).
It also sets W+0x1300 = 1.0 and W+0x12bc from a constant. So **T = W unless relinked** (G: twin wheels may share one body;
code falls back to a static default T at `[a01fe40]` when null).

### B2. Field table (W-relative, types, evidence)

| Offset | Type | Meaning | Conf. | Evidence |
|---|---|---|---|---|
| W+0x14 (T+0x14) | f32 | **wheel angular velocity, rad/s** | M-H | `518da30` (wheel-speed getter): driven wheels with T+0x8>0 return `[T+0x14]` (`518daa8`); `5135430`: `W+0x13c0 = W+0x1290 · T+0x14 · X+0x1d70[i]` (`513558a..51355ab`) = tread speed along the forward axis; W+0x1280 spin angle integrated and wrapped to ±π (`51355e1..513562d`) |
| W+0x08 (T+0x8) | f32 | > 0 gate for "spins freely / driven". G: inertia or drive share | M | tested `>0` in 0x5198890, 0x518da30, 0x51d5fa1 |
| W+0x50 (T+0x50) | vec4 | body linear velocity (minus ground velocity → rolling speed) | M | `518db01 vmovaps xmm1,[rsi+0x50]; vsubps; vmulps [rcx+0x1220]` |
| W+0x1c / W+0x20 | f32 | brake coefficients (low / high speed, chosen by `D+0xe8²` vs speed²) | M | `5192813 mov ebp,0x1c / 5192a35 0x20; 5192844 vmulss xmm0,[rax+rbp]` |
| W+0x1290 | f32 | **wheel radius, m** | M-H | × ω above; `5192c2e vdivss xmm1,[r14+0x1290]` (torque/radius); `24f870f vdivss xmm0,[rax+0x1290]` |
| W+0x84 (R2+0x4) | f32 | contact depth or compression (> 0 when touching) | M | copied to Y+0x1378; part of the contact flag |
| W+0xa0 (R2+0x20) | u32 | contact present (hit count / instance) | M | contact flag; `4fbcfc0` returns `ecx≠0`; the drivetrain counts driven wheels with it ==0 as airborne (`51989e9..51989f6`) |
| W+0xd0 / W+0xf0 (R2+0x50/+0x70) | vec4 | contact position / normal (G) | G | `26f1af vmovaps xmm9,[r13+0x50]`, `26f0fd vcmpeqps …,[r13+0x70]` |
| W+0x118 (R2+0x98) | u32+u16 | ground entity handle (+0x11c u16 bound component, 0xfffe = none) | M | `5136c95 mov ecx,[rbp+0x118]` → entity table `[abbf348]+0x28` → its velocity (+0x50/+0x80); `26f218 movzx edx,word [r13+0x9c]` |
| **W+0x90..0x9c (R2+0x10..0x1c)** | packed | **surface material id, candidate** (13 bytes cleared as one block, then flag byte +0x1d) | **G** | ctor `603f20/506ee90`: `mov [rcx+0x10],0; mov [rcx+0x15],0; and byte [rcx+0x1d],0xc0; or 0x20`, the layout of RAGE's packed `phMaterialMgr::Id`. Not proven: confirm by diffing on asphalt vs dirt (§D) |
| W+0x134 (R2+0xb4) | f32 | init −1. Averaged over steered wheels by the assist (×6.67, clamp 1). G: suspension compression 0..1 | G | `506ee90 vmovlps [rcx+0xb0], (-1,-1)`, `5138bed vaddss xmm0,[rdx+0xb4]` |
| W+0xae0 (R1+0x0) | ptr | tyre parameter block (its +0x80 > 0 gates the load solve, +0x84/+0x88 grip curve) | M | `5194333 mov rcx,[rax]; vmovss xmm5,[rcx+0x80]`; `4ea9d1b mov rax,[rcx]; [rax+0x84],[rax+0x88]` |
| W+0xb64 (R1+0x84) | f32 | slip-like factor: lateral grip × it (`51d5fcd`), rolling ω × (1 − min(1,\|x\|)) (`518db12..518db3c`), summed by the drivetrain. G: longitudinal slip ratio or lock fraction | G |  |
| **W+0xb90 / W+0xb94 (R1+0xb0/+0xb4)** | f32×2 | **contact-patch velocity relative to the ground: [0] lateral (on X+0x1ed0[i]), [1] longitudinal (on X+0x1d70[i]), m/s** | M-H | `4ebd140`: `[r14+0] = v·[rsi+r15+0x1ed0]`, `[r14+4] = v·[rsi+r15+0x1d70]`; `5135571 call 5135720(R1,&that)`: `5135761 vmovaps [rcx+0xb0],xmm0` |
| W+0xba0 (R1+0xc0) | f32×2 | (prev − new) / R1+0xd8: rate of the above (relaxation) | M | `5135720` |
| **W+0xbbc (R1+0xdc)** | f32 | **tyre normal load, N** (≥ 0; 0 = airborne) | M | written only in the load solver `519385a vmovss [r13+0xdc],xmm0` (result of 0x5194250, `vmaxss …,0`, reached only when Y+0x1428[i]==1); read as the tyre model's load argument `24f896f vmovss xmm1,[rdx+0xdc]` → `[rsp+0x20]` of 0x4ea95d0; `>0` gates braking (`51926e8`) |
| W+0xbc8 (R1+0xe8) | f32 | peak of the load | M | `5193874..519388e vmaxss; vmovss [r13+0xe8]` |
| **W+0xbcc (R1+0xec)** | f32 | **per-wheel grip multiplier** (tyre-input +0x90 from 0x51d64b0: camber × road context) | M | `51d5f21 vmovss [rsi+0x90],xmm0` then `51d5d66 vmovss xmm0,[rdi+0xd0]; 51d5d6e vmovss [rbx+0xec],xmm0` |
| W+0xbd0 (R1+0xf0) | f32 | camber/inclination angle, rad | M | `5137028 vmovss [rax+0xf0],xmm0` after the acos/W+0x12bc math in 0x5136850 |
| W+0x12bc / +0x12c0 / +0x12c4 | f32 | applied steer angle / previous / steer part (phase 1.5) | H | §A3 |
| W+0x13b0 / W+0x13c0 | vec4 | Y+0x200 copy / tread velocity vector | M | 0x5135430 |
| O+0xc8+k (k = id − 0x1e, k < 22) | u8 | wheel id → wheel index (0xff = none). Ids 0x1e.. are the game's wheel ids | H | `52eb880: lea eax,[r8-0x1e]; cmp eax,0x15; movzx eax,byte [rcx+rax+0xc8]; mov rcx,[rcx+0x98]` |

Tyre forces: the tyre model is **0x4ea9610** (wrapper 0x4ea95d0), with args `rcx = R1`, `rdx = out (0x30 B)`, `r8 = &contact velocity`,
`r9 = tyre-input block`, `[rsp+0x20] = load R1+0xdc`. Its inputs are built per wheel by **0x51d5e40** (`TI+0x70/0x74` grip
multipliers for the long./lat. axes, `TI+0x90` grip factor, `TI+0x94` from `4eaa020(R1+0x8, R1+0x18)`, `TI+0x98 = W+0x12d0`,
`TI+0xa5/a6` = bits 38/9 of W+0x1190). The solver 0x24f83f0 keeps `out` on its stack (`24f89ac vmovups [rbp-0x20],ymm1`)
and only uses `out+4` × radius as wheel torque (`24f89b6 vfnmadd231ss xmm11,xmm7,[rbp-0x2c]`). **So Fx/Fy are not persisted.**
For FFB use load × f(slip angle) computed from W+0xb90/0xb94, or rely on the measured lateral acceleration.

Surface: I did not find a material-to-friction lookup. The road context `ctx = *(X+0x2e0)` (fields +0x8, +0x10, +0x18, +0x1c,
+0x34, +0x38, +0x58 ptr, +0x74 mode 2/3) feeds the grip factor (`51d65ea..51d6630`), G: weather or terrain. Runtime diffing (§D)
is the fastest route. Look for a byte in W+0x90..0x9c that is constant on asphalt and changes on dirt/grass, and for W+0xbcc dropping.

## C. Tyre damage and detached wheels

| Item | Where | Conf. | Evidence |
|---|---|---|---|
| **Wheel missing or disabled** | **`W+0x1190` bit 31** (`byte W+0x1193 & 0x80`) | M (that it disables the wheel), G (detached vs. burst) | drivetrain 0x5192470: `5192699 test byte [r14+0x1193],0x80; jne next-wheel` (no brake/drive torque at all). A gameplay check 0x9716d0 fetches wheels by id (`52eb880(O,0x1e)`, `(O,0x20)`) and fails with code 0x92 if `byte [W+0x1193] & 0x80` (`971a21`, `971a43`). Audio 0x20f7ce0 tests `(W+0x1190 & 0x1_8000_0000) == 0x8000_0000` (`20f802c`) |
| **Lateral grip cut to 30 %** | **`W+0x1190` bit 2** | G (flat/burst?) | `51d5f48 mov rax,[rdi+0x1190]; test al,4; jne 51d62e4` → `vmulss xmm0,[rsi+0x74],[615ae90]=0.3` |
| Grip × 2 or 1 | bit 3, via `54cb650(W)+0x74 & 1` | M | `51d5f57 test al,8 → 51d62f3` |
| Rolling-resistance term TI+0x9c = 0.07 | bit 29 | M (effect), G (meaning) | `51d60cf bt eax,0x1d; jb 51d61d2: mov [rsi+0x9c],0x3d8f5c29`. Set for driven wheels by 0x2113610 (`2113905 or qword [rax+0x1190],0x20000000`, its only caller is 0x479cda9) |
| One-shot reset | bit 8 | H | `5191436 bt eax,8; jb 5191960: and rax,~0x100; mov [r12+0x1190],rax` |
| Handbrake-type torque | bit 26 (`W+0x1193 & 4`) | G | `51929cd test byte [r14+0x1193],4 → 5192a0b … vaddss [r15+0x3c]` |
| Tyre health float | **not found on W** (no 1000.0 initialiser in the W ctor). The audio wheel object stores `TyreHealth` (joaat 0x8f70737e) at **audio+0xaac**, with `SurfaceDepth` 0x8020353e at +0xa6c and `GroundSpeed` 0x89a858e5 at +0xa74. `53d5610(audio)` returns the gameplay W | M | `20f7ebb vmovss xmm6,[rsi+0xaac]; mov edx,0x8f70737e; call [vtbl+0x18]` |
| Tuning names | `TyreBurst` (0xd5017ef1) → +0x5c, `WheelDetach` (0x5bd0535a) → +0xb4, f32 (type 0xd) in a big name→field switch (0x240a0d0..0x2411805, a pdata-less leaf). It is a tuning or reflection struct, not per-wheel state | M | `2411518 cmp edx,0xd5017ef1 → 241175c add rcx,0x5c`; `2411564 cmp edx,0x5bd0535a → add rcx,0xb4` |
| `TyreDamage` (0xefd120f4) | used once at 0x5be48d2 (in 0x5be0ae0). Not followed | – | – |

Writers of `W+0x1190` that are worth a runtime breakpoint or diff if the bits above do not move: 0x1edcf70, 0x24f1b40, 0x268af40,
0x930920 (also `or byte [rsi+0x1193],0x20`), 0x8c5130, 0x1363800 (init), 0x1f81690 (`or [rsi+0x1190],2`), 0x5ecc90 (`or …,0x40000`).

## D. Research-build logging spec (one session)

Sampling: once at `car found`, then **every 200 ms while seated as driver and |v| > 1 m/s**, plus an immediate dump when
`W+0x1190` changes on any wheel (edge-triggered, compare to the last value). All reads are guarded (`read_guarded`). The poller
thread is fine for everything (no hook needed). The per-wheel cost is ~1.1 KB. Log as hex blocks so offsets can be diffed offline.

Once per car:
```
wheels: n=*(i32)(O+0x94) idmap=O+0xc8[0..22] (u8) ; for each i: W_i, flags1198=u32 W+0x1198, flags1190=u64 W+0x1190,
        radius=f32 W+0x1290, T=W+0x1188 (expect == W), ratio=f32 W+0x1300, tyreParams=*(W+0xae0), mode=u32 Y+0x1cc,
        O+0x182 (u8), D+0x2c, D+0x208
```
Every 200 ms, per wheel (compact line):
```
w{i}: on={u8 Y+0x1428+i} omega={f32 W+0x14} load={f32 W+0xbbc} peak={f32 W+0xbc8} vlat={f32 W+0xb90} vlong={f32 W+0xb94}
      grip={f32 W+0xbcc} camber={f32 W+0xbd0} slipk={f32 W+0xb64} depth={f32 W+0x84} hit={u32 W+0xa0}
      ground={u32 W+0x118:x} mat?={hex W+0x90..0x9e} c134={f32 W+0x134} steer={f32 W+0x12bc} f1190={u64 W+0x1190:x}
```
Every 1 s, per wheel (raw blocks for offline diffing):
```
W+0x0000..0x0080   (0x80)   spin body T
W+0x0080..0x0140   (0xc0)   contact record 0 (material candidate inside)
W+0x0ae0..0x0bf0   (0x110)  tyre state R1
W+0x1160..0x1320   (0x1c0)  config + flags + steer
```
Session script (the tester), each step about 20 s, the step announced in the log by pressing a key (`mark: <step>`):
1. **Asphalt, steady cornering** left then right at ~40 km/h. Expect load to shift to the outer wheels (sum ≈ m·g ≈ 15.5 kN for 1580 kg),
   vlat sign to follow the turn, ω·radius ≈ vlong + car speed, grip ≈ constant.
2. **Dirt, then grass**, the same manoeuvre. Look for the byte or word in W+0x90..0x9e (and `mat?`) that changes with the surface
   and stays constant within it, and for W+0xbcc (grip) or the slip values changing.
3. **Shoot one tyre** (car stationary, then drive slowly). Diff W+0x1190 (expect bit 2 or bit 31) and the raw blocks for a float
   that drops (health/pressure), and note which wheel index it is (idmap).
4. **Detach a wheel** if possible (heavy crash or explosion). Expect bit 31, on=0 forever, load 0, and maybe T/W+0x1188 relinked.

Pass criteria: B is confirmed if load, vlat/vlong and ω behave as above. The surface id is confirmed if one field partitions the
asphalt/dirt/grass steps. C is confirmed if a W+0x1190 bit or a float changes exactly at the shot and the detach.
