# Rain, puddles / water, wheel detach (build 1.0.2.1)

Date: 2026-12-16. Static, read-only analysis of `larp-image-b99f876b74d4a77f.dll`. All addresses are RVAs
(`.text` file offset = RVA - 0xc00). **Nothing here has been observed in a running game**: every "expected value"
is what the code implies. Confidence: **H** = the decoded code shows the writer and/or a reader with that meaning,
**M** = the code is clear but the meaning is partly inferred, **G** = guess.

Decoder: `dis.js` in this folder (a small home-made x86-64 decoder; `node dis.js <rva> f` prints a function,
`xref.js lo hi` finds RIP-relative references, `disp.js hex` finds `[reg+disp]` users). Some SSE4/AVX mnemonics are
printed raw, and a few conclusions about vector maths are read by hand; they are flagged below.

Names as in research-phase2: O = comp 0x32, S = drivetrain sim, `W_i = *(S+0x2f8+8i)`, `base` = image base.

## 0. Summary

| Signal | Read | Type | Range | Conf. |
|---|---|---|---|---|
| Rain intensity now | `base+0xab46204` | f32 | 0 = dry, > 0 raining (probably up to 1) | M-H |
| Road wetness | `base+0xab46228` | f32 | clamped 0..1, lags rain both ways | **H** |
| Road wetness, unclamped | `base+0xab46220` | f32 | weather min..max | H |
| Puddle fill level (global, slower) | `base+0xab4622c` (clamped copy `base+0xab46230`) | f32 | follows wetness slowly | M-H |
| Puddle map around the player | `base+0x84db974`, valid if `u8 base+0x84db920 == 1` | u8[64*64], /255 | 0 = no puddle, 1 = full | M-H |
| Water depth at a wheel (sea, lake, river) | `f32 W_i+0x13d8` | f32 m | 0 = dry, else water Z - wheel point Z | **H** |
| Depth in a "surface volume" at a wheel | `f32 W_i+0x137c`, material VFX group `u32 W_i+0x1388` | f32 / u32 | 0 = none | M (meaning G) |
| Surface type hash at a wheel | `u32 W_i+0x139c` | joaat | `0x600d74fe` = "Puddle", `0xcadd9676` = "water", `0xca1d58f8` = ? | M (writer not found) |
| Wheel detached (fragment gone) | `u64 W_i+0x1190` bit 9 (`0x200`) | bit | 0 -> 1 when the wheel's fragment group is gone | M-H |
| Wheel missing / not driveable | `u64 W_i+0x1190` bit 31 | bit | 0 -> 1 | M (writer not found) |
| Wheel fragment group index | `i16 W_i+0x11ae` | i16 | -1 = no detachable part | M-H |

## 1. Rain and road wetness

### 1.1 The wetness integrator: function 0xd74bf0 (H)
```
d74c1b c5fa103ded17dd09   vmovss xmm7,[ab46410]        ; override; >= 0 forces the value (init -0.01)
d74c2b 0f83ff000000       jae    d74d30                ;   -> [ab46220] = [ab46228] = override
d74c31 c57a100d4753dd09   vmovss xmm9,[ab49f80]        ; max wetness (from weather)
d74c41 c57a10053353dd09   vmovss xmm8,[ab49f7c]        ; min wetness (from weather)
d74c49 c5fac205b215dd0901 vcmpss xmm0,xmm0,[ab46204],1 ; 0 < rain ?  -> target = min(1,max) else min
d74c52 c57a1015c615dd09   vmovss xmm10,[ab46220]       ; current wetness
d74c6d c4c1782ec2         vucomiss xmm0,xmm10 ; ja d74d42
d74d42 c46229991dfd14dd09 vfmadd132ss xmm11,xmm10,[ab46248] ; wetting: cur + dt*rate, min(max)
d74c9e c46279bd15a515dd09 vfnmadd231ss xmm10,xmm0,[ab4624c] ; drying:  cur - dt*f()*f()*rate, max(min)
d74cb5 c5fa11156315dd09   vmovss [ab46220],xmm2        ; wetness, raw
d74cce c5fa11155215dd09   vmovss [ab46228],xmm2        ; wetness, clamped 0..1
d74cf8 c5fa113d2415dd09   vmovss [ab46224],xmm7        ; (wet - min)/(max - min)
```
dt is `[abbef4c]`, the frame time already known from phase 2. It tail-jumps to 0xd74d60 (puddle level, 1.3).

### 1.2 It is what the game's own wheel audio uses for wetness
The getter 0x50cd320 returns `f32 [0xab45e80+0x3a8]` = **0xab46228** (or `+0x3a0` = 0xab46220, chosen by a per-thread byte):
```
50cd32d b8a8030000      mov eax,0x3a8
50cd332 488d0d478ba705  lea rcx,[ab45e80]
50cd339 c5fa100408      vmovss xmm0,[rax+rcx]
50cd343 b8a0030000      mov eax,0x3a0
```
It is called through 0x50dd3d0 at 0x4ee402, inside the per-wheel audio update 0x4edde0, and becomes the wheel's
wetness at audio+0xa88: `4ee407 vmulss xmm0,xmm0,[rsi+0xabc]`, `4ee422 vmaxss`, then max with the puddle map (2.2).

### 1.3 Rain intensity and puddle level
- Rain: `1d907d7 c5fb104018 vmovsd xmm0,[rax+0x18]`, `1d907dc c5fb1105205adb08 vmovsd [ab46204],xmm0` in the weather
  update 0x1d906e0 (copies two f32 of the current weather record: 0xab46204 and 0xab46208). ~70 readers of
  0xab46204 across the game. That it is rain is inferred from its role as the wetting gate above. M-H.
- Puddle level: 0xd74d60. If wetness `[ab46220]` > `[ab4622c]`, `[ab4622c]` rises by `dt*[ab46250]` up to the wetness;
  otherwise it falls with its own rate (0x506f6f0) down to the wetness. `d74ddc` stores `[ab46230]` = the same clamped to
  `[ab49f84, ab49f88]`. Override: `f32 [ab46414] >= 0` (then only ab4622c is written, ab46230 goes stale). M-H.

No pointer chain is needed: all are static, `base + RVA`. They are in .bss (zero in the file).

## 2. Puddles and standing water

### 2.1 Water depth per wheel: `f32 W+0x13d8` (H)
In the wheel process function 0xf3720 (rsi = W):
```
f3ca5 e816e92305         call 53325c0                  ; water surface query, height out -> [rsp+0xa0]; eax != 0 = found
f3caf 85c0 / 7476        test eax,eax ; je f3d29       ; not found: xmm13 = 0
f3cc2 c5fa108424a0000000 vmovss xmm0,[rsp+0xa0]        ; water Z
f3ccb c4c119c6cc01       vshufpd xmm1,xmm12,xmm12,1    ; Z of the wheel's test point
f3cf1 c57a5ce9           vsubss xmm13,xmm0,xmm1        ; depth
f3d17 c5fa1086d8130000   vmovss xmm0,[rsi+0x13d8]      ; previous depth, passed with the new one to 17fc310 (splash)
f3d29 c4c1325fc5         vmaxss xmm0,xmm9,xmm13        ; max(0, depth)
f3d2e c5fa1186d8130000   vmovss [rsi+0x13d8],xmm0
```
Caveat: when the gate at `f3b9a` (r14b, normally 1) is 0, the store is skipped and the last value stays.
This is real water bodies. Rain puddles are a screen/GPU effect (2.2) and will not show up here.

### 2.2 Rain puddles: a 64x64 map read back from the `puddleDetectCS` compute shader (M-H)
- 0x57010f0 loads the shaders `"puddledetect"` (0x677ac34, `lea` at 0x57011fb) and `"puddleDetectCS"` (0x6786d72, `lea` at
  0x57011a8) and sets up the globals at 0x84db940..0x84db974.
- 0x328ef50 copies the readback into `0x84db974` (`328f455 lea rcx,[84db974]`, memcpy 0x5f40560).
- 0x6558c0 sets the centre: `655908 vmovaps xmm0,[rdi+0x70]` (local player `[ab56e38]`, or its vehicle), `655924 mov [84db920],al`
  (valid), `65592a vmovaps [84db910],xmm0` (centre, vec4). 0x655590 sets the extent `[84db930]` = (15, 15, 4, 15) m.
- 0x52db830 `sample(pos) -> f32 0..1`: bounds check, `(pos - centre)/extent * 64` (`[615a3d8]` = 64.0), index = u + 64*v
  (`[616e300]` = (1, 64)), four bytes bilinear, `* [615a130]` = 1/255.
- Reader on the wheel: 0x4edde0, `4ee42e call 51b850` (wheel world position), `4ee436 call 52db830`, max'ed into
  audio+0xa88. Also `4edf40 call 52db830`: if > 0.1 it becomes `SurfaceDepth = value * 0.1` (audio+0xa6c).

So per wheel: sample the grid at the wheel's world XY. **Not proven**: the u/v axis directions (I read the bounds, the
scale and the stride; I did not prove the sign of either axis), and whether the map already includes the wetness level.
Orientation-free first version: mean or max of the central ~12x12 cells (the car is at the centre, 15 m / 64 = 23 cm per cell).

### 2.3 Where the audio's "SurfaceDepth" comes from (in priority order, 0x4edef0..0x4edf88)
1. `W+0x13d8 > 0` -> that (water depth).
2. else `W+0x137c > 0` -> that; `4ee712 cmp [rdi+0x1388],0x96` marks material VFX group 150 as the "in water" case.
3. else puddle map at the wheel position > 0.1 -> `0.1 * value`.
4. else `u32 W+0x139c` is `0x600d74fe` (joaat "Puddle"), `0xcadd9676` (joaat "water") or `0xca1d58f8` -> 0.01
   (`4edf53 8b879c130000`, `4edf59 3dfe740d60`, `4edf64 3d7696ddca`, `4edf6f 3df8581dca`).
5. else 0.

`4ee33c c57a11b66c0a0000 vmovss [rsi+0xa6c],xmm14` stores it. So SurfaceDepth is derived; the mod can read the inputs on W
and does not need the audio object.

W+0x137c / +0x1388 are part of a struct at W+0x1360 filled by 0x53d0290 -> 0x7b5af0 from the material `W+0x128`, only for
materials whose table entry has byte +0x8c == 1, and only within 25 m (625 = 25^2) of a reference point; +0x1388 is the
material table's `+0x40`. +0x137c looks like a distance to the found surface point (hand-read vblendps). Meaning G
(mud, marsh, shallow water decal?). The writer of W+0x139c was not found (only the ctor init to 0 at 0x5f093f and
accesses through `lea`).

Ruled out: `W+0x13dc` is not wetness (0x4f53a20 heats it with wheel speed and cools it: looks like tyre temperature).

## 3. Wheel torn off

### 3.1 `W+0x1190` bit 9 (0x200): fragment group gone (M-H)
Per-wheel update 0x8c5130 (rsi = W):
```
8c5193 0fb796ae110000   movzx edx,word [rsi+0x11ae]   ; the wheel's fragment group index
8c519a 488b8f70010000   mov   rcx,[rdi+0x170]         ; fragment instance data
8c51a1 e8caa75704       call  4e3f970                 ; al = (idx == -1 || i16 [[rcx+0x180] + 2*idx] == -1)
8c51a6 84c0 / 7532      test al,al ; jne 8c51dc       ; al = 1: the group no longer exists
8c51e3 0fbae009         bt    eax,9                   ; eax = [W+0x1190]; already flagged?
8c51e7 730f             jae   8c51f8                  ; no: 8c5216 call 56deba0 (one-shot event), then
8c51e9 480d00020000     or    eax,0x200               ;     set bit 9
8c51ef 48898690110000   mov   [rsi+0x1190],rax
```
`4e3f970` is a leaf: `6683faff` cmp edx,-1; `488b8980010000` mov rcx,[rcx+0x180]; `66833c41ff` cmp word [rcx+rax*2],-1; sete al.
So bit 9 is set, once, the first time the wheel's breakable part is absent. Note `idx == -1` also returns true: **require
`i16 W+0x11ae != -1`**, and take a 0 -> 1 edge (a model without that part, or a car already wrecked at entry, can read 1
from the start). 0x1a7450 (wheel reset) sets bit 8 only when `W+0x11ae != -1`, consistent with that index meaning
"detachable".

### 3.2 `W+0x1190` bit 31: wheel missing (M, writer not found)
Readers only (`test byte [W+0x1193],0x80`):
- 0x5192699: no brake or drive torque for that wheel.
- 0x55c6740 (`55c67f8 41f6829311000080`): computes the **fraction of steered wheels with bit 31** and of driven wheels with
  bit 31 (`55c67c1 test r10d,r10d; jns`) against thresholds: a "too many wheels missing to drive" check.
- 0x3d0b5f0, 0x11df550, 0xcb9bf0, 0x9716d0: skip or refuse when set.
- Audio 0x20f802c: `(f1190 & 0x1_8000_0000) == 0x8000_0000` silences the wheel's surface (bit 31 set, bit 32 clear).
  Bit 32 is used with `radius - W+0x1284` in 0x3d0b5f0 (G: running on the rim).

### 3.3 List and count
Nothing seen removes W from `O+0x98` or changes `O+0x94`: 0x8c5130 keeps processing a wheel whose group is gone. Do not
wait for the count or a pointer to change. Not proven for every path.

The tuning name `WheelDetach` (0x5bd0535a, one reference at 0x2411566) is a reflection field and leads to no state.

## 4. In-game probe plan (one session, ~15 min, research build, Kerosene)

Log at 10 Hz while seated, plus on every change of the integer fields:
```
g: rain=f32[base+ab46204] wet=f32[base+ab46228] wetraw=f32[base+ab46220] pud=f32[base+ab4622c] pudc=f32[base+ab46230]
   ovr=f32[base+ab46410],f32[base+ab46414] min=f32[base+ab49f7c] max=f32[base+ab49f80]
map: valid=u8[base+84db920] c=vec4[base+84db910] e=vec4[base+84db930] sum/max of the 4096 bytes + max of the central 12x12
w{i}: water=f32[W+13d8] vol=f32[W+137c] grp=u32[W+1388] hash=u32[W+139c] f1190=u64[W+1190] frag=i16[W+11ae]
      mat=u16[W+128] on=u8[Y+1428+i] load=f32[W+bbc] pos=vec4[W+d0]
```
Steps, a `mark:` before each:
1. Clear weather, dry road, 30 s. Expect rain 0, wet near its min, water 0, frag != -1 on all four, bits 9 and 31 clear.
2. Kerosene: heavy rain, stay on the road 3 min. Expect rain > 0 at once, wet ramps up, pud ramps later.
3. Still raining or just after: find a visible puddle, park with the whole car in it, then only the left wheels, then out.
   Expect map central max high / low. Dump the full 4 KiB map in the left-only position, driving north and again east:
   that fixes the u/v orientation. Note whether `hash` ever reads 0x600d74fe.
4. Clear weather again, 3 min. Expect rain 0 at once, wet decays first, pud decays slower.
5. Teleport to a beach: stop dry, then front wheels in the water, then all four, deeper, then reverse out. Expect
   `water` > 0 on the front pair first, growing with depth, back to 0 outside. Note `vol` and `grp`.
6. A muddy bank or marsh edge: same, watching `vol`, `grp`, `hash`.
7. Spawn a car, drive 10 s, then rip one wheel off (explosive near it or repeated hard side impacts), stay seated if
   possible and keep logging while stopped. Expect bit 9 and/or bit 31 to go 0 -> 1 on that wheel only, `on` 0, load 0,
   O+0x94 unchanged. Record which bit comes first.
8. Control: shoot a tyre on another car (W+0x12d0 -> 0). Bits 9 and 31 must stay 0.
9. Repair or respawn. Note whether the bits clear.

Pass: 1.x if wet tracks steps 2 and 4; 2.1 if step 5 matches per wheel; 2.2 if the map follows step 3; 3.x if the bit
edges appear in step 7 and not in step 8.

## 5. FFB use (suggestion)
- Rain: scale self-aligning torque by `1 - k*wet` (the run 18 logs show the game's per-wheel grip does not change in rain).
- Puddle: per front wheel, map value * wet-level -> lighter wheel plus a short pull toward the side in the puddle.
- Water: `W+0x13d8` -> drag / damping rising with depth, asymmetric pull from left-right depth difference.
- Torn-off wheel: latch on the 0 -> 1 edge of bit 9 or 31 (3 consecutive polls, like the existing burst logic); a lost front
  wheel = strong constant pull to that side plus thump per revolution suppressed; a lost rear = smaller pull.

## Confirmed in game (2026-12-16, VODKA, Banshee)

- Rain `base+0xab46204` rises within 30 s of a thunderstorm; road wetness `base+0xab46228` climbs to ~1 over a few minutes and decays slowly after the rain.
- Per-wheel water depth `W+0x13d8`: 0 on land, then 0.04 to 2.2 m per wheel while driving into the sea (fronts first).
- Surface hash `W+0x139c` = `0x600d74fe` per wheel while driving through rain puddles (fronts first, then all four, then single wheels on the way out).
- Torn-off wheels: **not confirmed** (no wheel came off during the session). The mod acts on bits 9 / 31 only after the wheel was first read whole and then gone for 3 polls.
