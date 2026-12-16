# Cockpit steering wheel animation (build 1.0.2.1)

Date: 2026-12-16. Read-only static analysis of `%LOCALAPPDATA%\VODKA\cache\images\larp-image-b99f876b74d4a77f.dll`
(same image as the other notes: RVAs, `.text` file offset = RVA − 0xc00). Tools: a portable rizin 0.9.1 and a few
Node scripts in the session scratchpad (nothing installed, removed after the session).

Problem: with a 900° wheel the road wheels reach the full lock at ±450° (`steer_ratio` 15), but the steering wheel
drawn in the cabin turns much less: the game draws it from its own "Steering" value (the pad path), not from the
road-wheel angle that direct steering sets.

Confidence: **H** = the decoded code shows it, **M** = consistent, meaning inferred, **G** = guess.

## TL;DR

| Item | Result | Conf. |
|---|---|---|
| Vehicle bone ids | a hash → hierarchy-id table in `.rdata` at RVA 0x61f7a80.. (`{u32 joaat(name), u32 id}`): `wheel_lf` 0x1e, `wheel_rf` 0x1f, `wheel_lr` 0x20, `wheel_rr` 0x21 (the ids research-phase2 saw at O+0xc8), **`steering` 0x7f**, **`steeringwheel` 0x80** | H |
| Who turns the cabin wheel | **0x3d00740** (a per-vehicle visual update, 5 callers), at **0x3d00c21..0x3d00c53**: `SetComponentRotation(V, id 0x7f, axis 5, angle = GetSteering(C0C) × *(*(V+0x20)+0x218))` | H for the code, M that bone 0x7f is the rim seen in the cabin |
| The angle's input | `0x4fe3410` = the "Steering" value (joaat 0x74d5e091) of the vehicle's controls store, × a per-vehicle-type factor (`0x4fe3520`). It is the pad-processed steering (pad curve, speed reduction, smoothing; research-phase15 §2), **not** the road-wheel angle the direct-steering hook sets | H |
| The scale | `*(V+0x20)` = the model info (archetype), **+0x218** f32 = cabin-wheel angle (rad) at full Steering. Value per model to be read in game | H for the use, G for the unit |
| `SetComponentRotation` by hierarchy id | **0x528a820**: `bone = *(s16*)(*(*(V+0x20)+0xf8)) [id]`, then `jmp 0x528a840` (the same by bone index; prologue `41 57 41 56 41 55 41 54`, 33 direct callers) | H |
| Hook point | **redirect the call at base+0x3d00c4e** (`e8 cd 9b 58 01` → 0x528a820) to a thunk: for the player's vehicle (`rcx` = V) set the saved **xmm3** to the wheel's angle. Only this call site: no other bone, no other vehicle, no other caller of 0x528a820 is touched | H |
| Bone 0x80 (`steeringwheel`) | rotated at 0x3d00c82 on axis 4 by a one-shot value at `[rsi+0x46c]` (then FLT_MAX = nothing pending): not the per-frame steering | H for the code, G for the meaning |

## 1. Bone names and ids

The vehicle bone names are not stored as strings. Their joaat hashes are paired with the game's hierarchy ids in
`.rdata` (file offset 0x61f7a80 onward, 8 bytes per entry, sorted by name group):

```
61f7b40 81 22 63 c5 1e 00 00 00   wheel_lf  0x1e
61f7b48 65 a9 f7 07 1f 00 00 00   wheel_rf  0x1f
61f7b80 d6 e1 12 65 20 00 00 00   wheel_lr  0x20
61f7b88 88 e0 8b 63 21 00 00 00   wheel_rr  0x21
61f7c30 b1 d4 e2 80 3c 00 00 00   suspension_lf 0x3c
61f7c98 0d 36 f1 e7 45 00 00 00   hub_lf    0x45
61f9068 91 e0 d5 74 7f 00 00 00   "steering"      0x7f
61f9070 74 9c fa 4e 80 00 00 00   "steeringwheel" 0x80
```

`joaat("steering")` is 0x74d5e091, the same hash as the controls key "Steering" (case-insensitive joaat). The wheel ids
match the wheel-id map of research-phase2 (O+0xc8+k, k = id − 0x1e), which confirms the table.

## 2. The per-frame cabin wheel rotation (0x3d00740)

```
3d00b8b mov   ebp,[rdi+0x9c]             ; rdi = V (CVehicle), ebp = its handle
3d00b91 mov   r12,[rdi+0x20]             ; model info
3d00b97 call  4ec2d10                    ; controls component (comp 0x0c) of the handle
3d00ba7 call  4fe3410                    ; xmm0 = GetSteering: value "Steering" × type factor
3d00bb2 vmovaps xmm7,xmm0                ; (0 when there is no controls component)
3d00be4 cmp   byte [r12+0x3db],0 ; jns skip      ; model flag (bit 7): the model has a turning wheel
3d00bef mov   al,[rdi+0xfa] ; add al,0xf9 ; cmp al,2 ; jb skip   ; vehicle types 7 and 8 skipped
3d00c02 mov   ecx,[rdi+0xb4] ; and ecx,0x3e ; cmp ecx,0xe ; jz skip
3d00c18 call  3d01df0 ; test al,al ; jnz skip    ; (a state check on the ped/seat object)
3d00c21 48 8b 47 20          mov rax,[rdi+0x20]
3d00c25 48 89 f9             mov rcx,rdi                 ; V
3d00c28 ba 7f 00 00 00       mov edx,0x7f                ; bone "steering"
3d00c2d 41 b8 05 00 00 00    mov r8d,5                   ; axis
3d00c33 c5 c2 59 98 18 02 00 00  vmulss xmm3,xmm7,[rax+0x218] ; angle = Steering × scale
3d00c3b c6 44 24 30 00       mov byte [rsp+0x30],0
3d00c40 48 c7 44 24 28 00 00 00 00  mov qword [rsp+0x28],0
3d00c49 c6 44 24 20 01       mov byte [rsp+0x20],1
3d00c4e e8 cd 9b 58 01       call 528a820                ; SetComponentRotation(V, id, axis, angle, …)
3d00c53 …
```

`0x4fe3410` (GetSteering):
```
4fe3420 mov r8,0x74d5e09100000000   ; key "Steering"
4fe342d call 4ec2da0 ; 4fe343c call 4ec2d90   ; value store read (as research-phase15 §2a)
4fe345a call 4fe3520                ; factor for (handle, vehicle type V+0xfa)
4fe345f vmulss xmm0,xmm0,xmm6
```

`0x528a820` (rotate by hierarchy id) and `0x528a840` (by bone index):
```
528a820 mov rax,[rcx+0x20] ; mov edx,edx ; mov rax,[rax+0xf8] ; mov rax,[rax]
528a830 movsx edx,word [rax+rdx*2]      ; hierarchy id → bone index
528a834 jmp 528a840
528a840 41 57 41 56 41 55 41 54 56 57 55 53 48 81 ec b8 00 00 00   ; push r15..rbx; sub rsp,0xb8
528a875 vmovaps xmm6,xmm3                ; the angle (rad), kept for 0x528aaa0
```

So the cabin wheel's angle is `Steering × scale`: it follows the pad steering (smoothed, reduced with speed), within
`±scale` at full Steering. With direct steering the road wheels no longer depend on Steering, so the two disagree.

## 3. The fix (gta6-wheel `wheel_anim`)

- Redirect the `call` at base+0x3d00c4e (checked: the 0x32 bytes 0x3d00c21..0x3d00c53 above, including the call's
  rel32 to 0x528a820; any other bytes → the feature stays off and says so in the log). A call-site redirect costs
  nothing elsewhere: no other caller of 0x528a820/0x528a840 goes through the thunk.
- In the thunk routine (game thread, atomics only): if `rcx` is the vehicle the wheel drives, the target is fresh
  (< 100 ms) and the scale `*(*(V+0x20)+0x218)` is non-zero, set the saved xmm3 to `−θ × sign(scale)`, θ = the wheel's
  angle from the centre in radians, right positive (`wheel_deg`: steer × wheel_range/2). The game's Steering and the
  scale are positive to the left (research-phase2: the game's steering is positive to the left), so a left turn of the
  real wheel turns the cabin wheel left by the same angle.
- Not applied: auto-drive (the game steers), the test pilot, passengers, on foot, `wheel_anim = 0`.

## 4. Still to check in game (research = 1 logs it)

- Bone 0x7f is the rim seen in the cabin (first-person view), and the sign (left = left).
- The scale per model (`*(V+0x20)+0x218`), and how the game's own angle compares (logged next to ours).
- The driver's hands: the arms are animated separately; at angles past the game's own range they may leave the rim.

## In game, 2026-12-16 (runs 1 to 5, Buffalo 2007, fake wheel, first person)

- Runs 1-2: the calls at 0x143d00c4e (vehicle, bone 0x7f) and 0x143d6cad3 (driver, 0x143d6c9d0) never run for
  the player's car (thunk counter 0, patches checked in the process memory). They stay hooked (other models may
  use them) but are not the visible wheel.
- Run 3, research probe on the entry of 0x14528a840 (every bone rotation; `research = 1` only): the player's car
  has one caller, returning to 0x143d00ca5, about 30 calls a second: the call at **0x143d00ca0**, bone
  `steeringwheel` 0x80, axis 4, angle `[rsi+0x46c]`, a mailbox (FLT_MAX when empty, emptied after the call).
- Runs 4-5: that call redirected. The game's own angle is **right positive** there (-103 deg holding left, +103 holding
  right, steering 0.76). With the mod: ±180 deg at 40 % of a 900-degree wheel, ±90 deg with `wheel_range_deg = 450`;
  screenshots show the rim turning the right way, the game's sign matches the mod's in every call.

### Who fills the mailbox, and the hands

Float writers of `+0x46c` in `.text`: 0x141188xxx/0x1411bdxxx (init), 0x141ddff0f, 0x141888884, 0x1452f90a6,
0x14548bc48, 0x1457c8359. The driving one is **0x14548bc48**, in the driver's animation update:

```
0x14548bbcc  mov ecx,[rdi+0x9c] ; mov dl,[rdi+0xfa] ; call 0x140bbe510   ; xmm0 = the steering for the anim
0x14548bbe5  mov edx,0x39d4b9c3 ; [rsp+0x34] = xmm0 ; call 0x14017c310   ; anim network float parameter (hands)
0x14548bc00  xmm1 = [rsi+0x34] * [0x146159bd4] - [0x145fc6ed8]
0x14548bc1a  xmm6 = xmm0 * [0x146159b38] * xmm1 ; [rsi+0x38] = xmm6    ; the wheel angle
0x14548bc48  [veh_obj+0x46c] = xmm6                                    ; the mailbox read at 0x143d00c6b
```

So the hands follow the animation parameter 0x39d4b9c3 (the game's steering), and the wheel is that steering times a
constant: about 135 deg at full steering for this car (103 / 0.763). The hands' clips cover that range only. At
±180 deg the hands are no longer seen on the rim (screenshot vY). Next: set the parameter from the real wheel's
angle (angle / the car's own full-steering angle, capped at ±1), so the hands sit exactly on the rim up to the
clip's end.
## The hands (2026-12-16, runs 6 to 14)

- The anim float `0x39d4b9c3` set at `0x14548bbfb` is the wheel's **max angle** from a per-model table (`0x140bbe510`,
  default `[0x14615a1a8]` = 360, Buffalo and Bus 135), not the steering. Giving it the real wheel's half range (450)
  and the hands `-rim/half` as steering: no re-grip animation, the hands stay on the rim (reverted).
- The hands are IK-attached to the rim. Putting the game's rim back at `0x14548bbdb` (driver animation, before the
  vehicle update) changes nothing: `SetComponentRotation` (`0x14528a840`) only **queues** the rotation
  (`0x144e2a370`, command `bone<<16 | 0x200`); it is applied later.
- Skeleton: `skel = 0x144e258a0(V)`, `arr = [skel]`, `n = [skel+0x1d8]` (bone count, 370 / 355), the slot map at
  `arr + n*0x60 + 0x30` (word per bone), local transforms at `arr + slot*0x30 + 0x30`, object transforms at
  `arr + n*0x30 + slot*0x30 + 0x30` (as `vtable+0xd8` → `0x144ec0a70` reads them).
- Hardware data breakpoint (`bone_watch.rs`, research only; 201 threads armed, no crash), 6 s holding the wheel:
  357 hits. Per frame, only a bulk copy reads the rim's **local** transform (memcpy `0x145f40570` called at
  `0x144f875e7`, a frame block marked `0xf00d`). The writes (`0x144da591b…0x144da59d8`, from `0x1448ab43b`) happen
  only while the angle changes. The object transform is barely read (`0x144f18104` gather, a few times): the hands'
  IK and the renderer read the per-frame copy, not this skeleton.
