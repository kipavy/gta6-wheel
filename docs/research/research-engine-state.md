# Research: engine running / off state (build 1.0.2.1, image `larp-image-b99f876b74d4a77f.dll`)

Date: 2026-12-16. Static analysis only; nothing below has been run in the game. All addresses are RVAs.
Decoder and helper scripts are next to this file (`dis.js`, `xref.js`, `ptr.js`, `scan.js`, `bits.js`, `bits2.js`);
`dl/scarlett.rs` is palmhook's public native table (commit 36dc523), used for the native handler RVA.

Confidence: **H** = the decoded code shows it. **M** = code shows part of it, the meaning is inferred. **G** = guess.

## 1. The state

Names: V = CVehicle, S = drivetrain sim, E = engine `*(S+0x30d0)` (as in the other notes).
New: **C12 = vehicle ECS component 0x12** (the "engine holder" of research-phase15 §1a).

```
C12 = ecs_slot_with_size(H & 0x1ffff, VEH_COMP_STRIDE, VEH_COMP_MAP, VEH_COMP_POOLS, 0x12)   ; getter 0x50572a0
    = *(S + 0x28)                                  ; X+0x18, stored by 0x2c6290 at 0x2c637c
check: (*(C12+0x08) & !0xf) == V
E   = *(C12 + 0xf0)   (engine array, stride 0x120, count u32 C12+0xec; a car has 1)
check: E == *(S + 0x30d0)
```

| Field | Type | Values | Meaning | Conf. |
|---|---|---|---|---|
| `C12+0x10` bit 2 (`0x4`) | u32 bit | 1 / 0 | **engine running** (gameplay state) | H |
| `C12+0x10` bit 3 (`0x8`) | u32 bit | 1 / 0 | **engine starting** (cranking, non-instant start) | H for set/clear, M for "cranking" |
| `C12+0x10` bit 7 (`0x80`) | u32 bit | | 4th argument of SET_VEHICLE_ENGINE_ON on an off call (GTA V: disableAutoStart) | H that it is stored, **G that anything honours it** (no reader found) |
| `C12+0x10` bit 6 (`0x40`) | u32 bit | | set/cleared by the off/on paths for a player driver; G: "switched off deliberately" | G |
| `C12+0x10` bit 14 (`0x4000`) | u32 bit | | set by an instant start | M |
| **`E+0xec`** | u8 | 1 / 0 | **the sim-side copy of "running": gates engine torque and the idle floor** | H |
| `E+0x34` | f32 rad/s | | revs; idle `E+0x74` is the lower clamp only while `E+0xec != 0` | H for the clamps below, M that it reaches 0 in the live sim |
| `E+0x11c` | u8 | | if 1, `0x51994f0` ignores `E+0xec` and derives its own gate from inputs (G: electric / special). Check it is 0 on the test car | M |
| `C12+0x18..0x38` | delegate | fn at `+0x30` | every change of a `C12+0x10` bit calls `[C12+0x30](C12+0x18, bit_index)`. **A raw memory write skips this notification** | H |
| `C12+0x60/0x64` / `C12+0x68` | u32 | frame no. | written at start / at stop | H |

## 2. Code evidence

**Native SET_VEHICLE_ENGINE_ON**, handler `0x4a93160` (`56 57 48 83 ec 38 83 79 10 00`, id `0x3465d18749b305eb`)
-> `0x1b8a8e0` (resolves the script handle) -> **`0x1b8a940`** (takes the CVehicle pointer).

In `0x1b8a940`:
```
1b8a974 e8 27 c9 4c 03      call 50572a0            ; rsi = C12
1b8a989 40 84 ed / 74 49    test bpl / je 1b8a9d7   ; on == 0 -> off path
1b8a991 e8 9a 1d 30 ff      call e8c730             ; on: "can this engine start" (health etc.)
1b8a9a6 e8 35 d5 87 fe      call 407ee0             ; on: start request
1b8a9e6 e8 45 93 cf 03      call 5883d30            ; off: stop
1b8aa8c ... c1 e1 07        shl ecx,7               ; off: bit 7 := 5th argument
```

**Stop, `0x5883d30`** (rcx = C12, the only argument it uses):
```
5883d30 56 57 53 48 83 ec 30 8b 79 10 48 89 ce      prologue; edi = [rcx+0x10]
5883d4d 83 e7 fb  89 7e 10                          clear bit 2 (then delegate, edx=2, at 5883ea0)
5883e21 83 e7 f7  89 7e 10                          clear bit 3 (delegate edx=3)
5883d89 ... 89 46 68                                C12+0x68 = frame
5883d9d 48 8b be f0 00 00 00                        for each E in [C12+0xf0], stride 0x120:
5883db1 e8 3a 3f ee fa                                call 767cf0(E, dl=0)
```

**`0x767cf0(E, dl)`**, the only shape of write to the sim flag:
```
767cf0 38 91 ec 00 00 00   cmp [rcx+0xec], dl
767d0a 88 91 ec 00 00 00   mov [rcx+0xec], dl
767d13 20 91 ee 00 00 00   and [rcx+0xee], !dl
```

**Start, `0x767660`** (rcx = C12, rdx = request `{u8 instant, u8 1, u8 alt, u8, f32 delay}`):
```
instant && !alt:
7676de f6 c1 04            test cl,4               ; already on?
7676e3 83 c9 04 89 4e 10   set bit 2 (delegate edx=2 at 767be6)
767a72 83 e1 f7            clear bit 3
767737 81 c9 00 40 00 00   set bit 14
767787 e8 64 05 00 00      call 767cf0(E_i, dl=1) for every engine
otherwise (76792e):
767979 e8 42 06 00 00      call 767fc0             ; 767fec 83 c8 08 = set bit 3 (starting), delegate edx=3
```
`0x407ee0(C12, dl=instant, r8b=alt, xmm3=delay)` only builds the request and calls `0x767660`.

**Sim torque gate on E+0xec** (E = rcx):
```
519c879 80 b9 ec 00 00 00 01   cmp byte [rcx+0xec], 1
519c883 0f 85 b0 01 00 00      jne 519ca39          ; -> vxorps xmm0: no engine torque

51994f0.. 5199508 80 b9 1c 01 00 00 01  cmp byte [rcx+0x11c], 1
5199515 8a 81 ec 00 00 00      mov al, [rcx+0xec]
519951d 74 74                  je 5199593           ; -> qword [rdx+4] = 0; with engine on: vmaxss with idle [rcx+0x74]
```
Both are called from the drivetrain path (`0x519c830` at 519b86b, `0x51994f0` at 51992be inside 0x5198890 and 519b891).

**Idle floor on the non-S path:**
```
518d854 80 b8 ec 00 00 00 00   cmp byte [rax+0xec], 0   ; lower clamp = E+0x74 only if running, else 0
518d877 c5 fa 11 40 34         vmovss [rax+0x34], xmm0
```

**Array rebuild keeps them in step:** `766d9c f6 46 10 04` (test bit 2) -> `7671a9 call 767cf0(E, 1)`.

## 3. Who writes it, and will the game fight a stall?

- **The game stops engines through the same function.** E.g. the per-vehicle update `0x602590`: `6026cb test [C12+0x10],4`,
  `6026d4 call 602780` (checks every engine), `602722 jmp 5883d30`. About 40 other call sites of `0x5883d30`. (H)
- **The game does restart engines by itself.** Several ped-task state functions do "if running bit clear, `407ee0(C12, 1, 0)`"
  (instant start): `0x180b1d0` (test at 180b56e, call at 180b584), `0x12700e0` (127010f / 12701b6), `0x3c74c40` (3c74c6c / 3c74ccc),
  and `0x407c30` (407d1a, unconditional call). `0x58ddf80` does a timed, non-instant start. (H that they exist.)
  **Not proven:** which of them runs for a seated player pressing throttle, and after how long.
- Every start path found goes through **`0x767660`** (direct callers: 407eff, 766279, 20c4055, 3b6d204, 49a15ec). So one gate there
  covers auto-restart. `766279` is in `0x7661a0`, which applies a replicated state struct and also rewrites other bits.
- **Handbrake side effect.** The input processor `0x381cb80` (vtable slot at 0x6511f10, writes key `0x281e61a5` = joaat("handbrake"))
  checks `381cd32 test [C12+0x10],4`: with the engine off and the car slow, it forces Handbrake = 1 if bit 3 (starting) is set, or
  if `0x603290` / `0x525aa60` allow it. So a stalled car may get held by the game, mainly while cranking. (H for the code, M for when.)

## 4. Functions to call / hook

| Use | RVA | Prologue | Args | Conf. |
|---|---|---|---|---|
| **Stall** (preferred) | `0x1b8a940` | `41 56 56 57 55 53 48 83 ec 30` | rcx = V, dl = 0, r8b = 1, xmm3 = -1.0, 5th arg u8 `[rsp+0x20]` = 1 (bit 7) | H |
| Stall (minimal) | `0x5883d30` | `56 57 53 48 83 ec 30 8b 79 10` | rcx = C12 | H |
| **Restart, instant** | `0x1b8a940` | same | rcx = V, dl = 1, r8b = 1, xmm3 = -1.0, `[rsp+0x20]` = 0. May refuse (`0xe8c730`: dead engine etc.) | H |
| Restart with cranking | `0x1b8a940` | same | r8b = 0 | M: it enters bit 3; what completes bit 3 -> bit 2 without a ped task is not proven |
| **Auto-restart gate (hook)** | `0x767660` | `41 57 41 56 41 54 56 57` (8 bytes, whole instructions, no RIP-relative) | rcx = C12, rdx = request. While stalled and rcx == player's C12, return without calling the original | H |

A skip with the existing observe-only `hook_entry` is possible by replacing rcx with a static dummy whose `+0x08 = V` and `+0x10 = 4`
and rdx with a zeroed request (it then returns at 767931), but a real "return early" hook is simpler to reason about.

**Thread.** Not proven statically. The game calls these from script natives, ped tasks and the per-vehicle update. The stop and start
paths fire delegates and touch audio/task state, so **do not call them from the physics/sim hooks or from the mod's poller thread**.
Call them from a game update/script thread (for example the PLAYER_PED_ID handler tick, 0x4504480, described in research-in-vehicle §2).
The gate on 0x767660 itself must be lock-free (atomics only), it can run on any of those threads.

## 5. Not proven

1. That the engine sound stops and the HUD/cluster tach follows. Expected, because the native is what scripts use and bit changes
   notify through the delegate, but no audio or HUD reader was traced.
2. That `E+0x34` falls all the way to 0 in the live sim while moving in gear (the wheels may drive it). The mod may need to write it.
3. Which auto-restart path fires for the player, and whether bit 7 suppresses any of them (no reader of bit 7 on C12 was found).
4. Calling thread safety (above).
5. Behaviour on bikes, boats, multi-engine vehicles, and on `E+0x11c == 1` engines.

## 6. Probe plan (one automated run, one car, flat road)

Log every 50 ms: `C12`, `u32 C12+0x10`, `u8 E+0xec`, `u8 E+0x11c`, `f32 E+0x34`, `f32 E+0x74`, speed, throttle `S+0x2fd8`,
handbrake `S+0x2fe0`, gear. Hook 0x767660 (log only at first): time, rcx == C12?, return address, request bytes.

| Step | Action | Expected if the model is right |
|---|---|---|
| 0 | Sit idle 3 s | `E == *(S+0x30d0)`, `C12 == *(S+0x28)`, bit 2 = 1, `E+0xec` = 1, `E+0x11c` = 0, revs ~ idle |
| 1 | Raw write `E+0xec = 0` only, full throttle 2 s, restore 1 | No acceleration, revs drop below idle. Sound probably continues. Proves the torque gate alone |
| 2 | Call stop: `1b8a940(V, 0, 1, -1.0, 1)` at idle, wait 5 s, no input | bit 2 -> 0, `E+0xec` -> 0, revs decay to ~0, sound stops, tach 0, and nothing turns it back on |
| 3 | Hold throttle 5 s, gate still off | Either bit 2 returns to 1 with a `767660` log line (its return address names the auto-restart path), or nothing happens. Note handbrake |
| 4 | Stop again, enable the 767660 gate, hold throttle 5 s | bit 2 stays 0, no acceleration, `767660` calls logged as blocked |
| 5 | Gate off for this call: `1b8a940(V, 1, 1, -1.0, 0)` | bit 2 -> 1, `E+0xec` -> 1, revs -> idle, sound back, car drives |
| 6 | Repeat stop at ~30 km/h in 3rd, throttle held, gate on | Car coasts with no torque. Watch `E+0x34`: if it does not fall, the mod must also write it |
| 7 | Stop, then `1b8a940(V, 1, 0, -1.0, 0)`, gate off, wait 5 s | Shows whether bit 3 -> bit 2 completes by itself (starter sound) or needs the instant call |

Pass = 2, 4 and 5.

## Confirmed in game (2026-12-16, VODKA, Banshee)

- `set_engine(V, 0, 1, -1.0, 1)` from the GET_GAME_TIMER handler (0x3e85810) stops the engine: bit 2 and E+0xec go to 0, revs to 0. Also while driving.
- Without a gate the game restarts it on the next throttle press. Skipping 0x767660 (return 0 to the caller) for the car's C12 keeps it off with the throttle held.
- Passing 0x767660 a dummy component instead of skipping it **crashes the game** (access violation at 0x7678aa). Skip the function.
- `set_engine(V, 1, 0, -1.0, 0)` with the gate open cranks it back to idle.
- The per-vehicle update 0x602590 did not run the calls for the player's car; GET_GAME_TIMER does.
