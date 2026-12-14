# Research: "is the player seated in a vehicle, and which one" for build 1.0.2.1 under VODKA

Date: 2026-12-13. Read-only research. Repos read at these commits (shallow clones):
skuza-oss/vodka `ad61e45` (GPL-3.0), jackonick/Manual-6 `b81bb19` (GPL-3.0), ACDevkit/Kerosene `9bdbe08` (MIT),
0x000NULL/vicehook `39a09cc` (MIT, the ViceHook source Kerosene's SDK comes from), ifBars/palmhook `36dc523`
(GPL-3.0, a Rust native host for the same build). Prologue bytes were read from the local cached image
`%LOCALAPPDATA%\VODKA\cache\images\larp-image-b99f876b74d4a77f.dll` (TimeDateStamp 1794606036, base 0x140000000).

## TL;DR

- **VODKA itself calls no natives.** Its seat detection (`crates/larp-hle/src/vehicle.rs`) reads memory only:
  the local-player global, then the ped's ECS vehicle component. You get the **CVehicle pointer**, its handle,
  driver vs passenger, the vehicle type (car/boat/aircraft) and wheelchair. VODKA calls it from its own pad-poll thread
  and from the game's input-update thread. You need no hook and no script thread.
- "larp calls natives from its hook on PLAYER_PED_ID" (Manual-6) means **ViceHook running under larp**. ViceHook detours the
  `PLAYER_PED_ID` handler (RVA 0x4504480). Each game frame it runs plugins inside that detour and calls handlers
  directly with a `{args*, results*, i32 argc, i32 retc}` context. palmhook does the same thing in Rust.
- The larp-side `set_in_vehicle` code that Manual-6 mentions is **not published**. It was in jackonick/Leonida, a larp
  fork that is now DMCA-blocked (HTTP 451). Manual-6 only contains the receiving end.
- **No repo documents a vehicle → gearbox offset.** I propose a short runtime calibration to find it (section 4).
- **Recommendation:** port VODKA's memory-read seat detection into our DLL (phase 1, no new hook). It gives a
  "seated as driver" bool and the CVehicle pointer. Use them to gate and filter the gearbox hook. Add the
  PLAYER_PED_ID tick (ViceHook/palmhook pattern) only if we need `GET_ENTITY_SPEED` or a native cross-check.

---

## 1. VODKA / larp

### 1a. Seat detection: memory reads, no natives
File: `crates/larp-hle/src/vehicle.rs` (GPL-3.0; the offsets are facts, but copying the code verbatim brings in GPL).

Constants (RVAs, build 1.0.2.1; the module header says `b99f876b`), lines 26-79:

| Name | RVA / offset | Meaning |
|---|---|---|
| `UI_FRONTEND_ACTIVE` | 0x9848c01 (u8) | frontend menu open |
| `USER_PAUSE` / `MENU_PAUSE` | 0xabbe2e0 / 0xabbe2e1 (u8) | paused |
| `SYS_PAUSE` | 0x7446278 (u8) | system pause |
| `LOCAL_PLAYER` | 0xab56e38 (u64) | local player **CPed\*** |
| ped `+0x30` (u8) | 3 = ped, 2 = vehicle | entity type |
| entity `+0x9c` (u32) | ECS handle (ped: `(h & 0x3e0000) == 0x60000`; vehicle: `== 0x40000`; index = `h & 0x1ffff`) | |
| `PED_COMP_STRIDE/MAP/POOLS` | 0xabbeecc (u32) / 0xabbeed8 (u64) / 0xabbeee8 (u64) | ped ECS tables |
| ped comp `0x47` | `+0x10` flags, bit `0x20` = in vehicle; `+0x898` = CVehicle\* | primary |
| ped comp `0x46` | `+0xdb2` bit0 set → `+0xda0` = CVehicle\* | fallback |
| `GLOBAL_COMP_REGISTRY` | 0xabbf3b0, stride 0x238; `+0x14` stride, `+0x20` map, `+0x30` pools, `+0x77` seat comp slot | vehicle seat component |
| seat mgr = seatcomp+0x40 | `u8 [+0]` driver seat idx; `u32 [+0x44 + 4*idx]` ped ref | driver check |
| `PED_POOL` / `ENTITY_POOL_PED` | 0xabb6918 / 0xabbe7d8 | ped pool (ped ref → CPed\*) |
| veh `+0x20` → model info | `(u8 [+0x99] & 7) == 5`; `u32 [+0x1dc]` = eVehicleType (0 car, 1 plane, 2 quad, 5 heli, 6 blimp, 7 bike, 8 bicycle, 9-11 boat, 12-13 train) | |
| `VEH_COMP_STRIDE/MAP/POOLS` | 0xabbdfe4 / 0xabbdff0 / 0xabbe000; comp 0x0d `+0x680` tag bitset; tag mgr 0x8566280; `joaat("wheelchair")` 0xb9c8d333 | wheelchair |

Logic (short excerpts, attributed to skuza-oss/vodka `vehicle.rs`):
- `in_play()` L376-390: no map, all pause/frontend bytes 0, `LOCAL_PLAYER != 0`.
- `seat()` L397-439: `player = *(base+LOCAL_PLAYER)`, `handle = *(player+0x9c)`, then `vehicle_ped_is_in()`. If a
  vehicle is found, `is_driver_of()` decides Driver vs Passenger. A wheelchair is reported as Passenger.
- `vehicle_ped_is_in()` L608-636:
  ```rust
  if let Some(comp) = ped_comp(base, ped_handle, PED_COMP_VEHICLE) {      // 0x47
      let flags = *(comp + 0x10) as u32; let veh = *(comp + 0x898) as u64;
      if flags & PED_IN_VEHICLE_BIT != 0 && ptr_ok(veh) && *(veh+0x30) as u8 == 2 { return Some(veh) }
  }
  ```
- `ecs_slot_with_size()` L510-541: `slot = u16 map[ent_idx*stride + comp_id]` (0xffff = none),
  `pool_base = *(pools + comp_id*16)`, `elem_size = *(pools + comp_id*16 + 8)`, `comp = pool_base + slot*elem_size`.
- `is_driver_of()` L656-672 and `ped_from_pool_ref()` L573-606 compare the seat manager's driver ped ref with the player.

Threads: `seat()` has no thread requirement. It is called from VODKA's pad-poll thread
(`modules/gameinput.rs:472`, `modules/gameinput/mnk.rs:2291`, every ~8 ms) and from the game's input-update thread
(`native_actions.rs:701`). Every read goes through `ptr_ok` checks (non-null, canonical, aligned). There is no SEH,
so VODKA accepts the read race.

Note: in VODKA, `BASE` is only set when `bindings.ini` (MnK) is active (`install_for`, L231-253). VODKA exports
nothing, so our DLL cannot call this function and has to reimplement the reads.

### 1b. Where VODKA touches native handlers at all
- `apps/larp/src/weather.rs:616-652`: VODKA detours the `_RESET_WEATHER_OVERRIDES` handler. Its comment says
  "Negative arg count at ctx+16 is a native-ID discovery query, not a script call". That is the same context layout as below.
- `native_actions.rs` hooks the per-frame input update (`INPUT_UPDATE` RVA 0x2232ff0, prologue
  `56 57 48 83 ec 48`, L50-51 and L673) using `larp_loader::callhook::hook_entry`. It reads control state there and
  calls no natives.
- VODKA does not touch 0x4504480 (PLAYER_PED_ID), 0x3e85700 or 0x5199c60 (grep). No conflict with us.
- Mod loading: `apps/larp/src/mods.rs` loads every `.dll`/`.asi` in `mods\` before the title starts. `.asi` files next
  to `vicehook.dll` are left to ViceHook. So a user can have ViceHook (and Kerosene) loaded **next to our DLL**.

## 2. Kerosene / ViceHook: how natives are called in this game

Kerosene goes through ViceHook's SDK (`sdk/vicehook/inc/main.h`, `nativecaller.h`): `nativeInit(id)`,
`nativePush64(cell)`..., `nativeCall()`. Only from a script fiber. Example: `src/game.cpp:52-60`:
`me() = PLAYER_PED_ID()`, `vehicle() = GET_VEHICLE_PED_IS_USING(me(), FALSE)`. Its driver test is
`IS_PED_IN_ANY_VEHICLE(p,0,0,0) && GET_PED_IN_VEHICLE_SEAT(v,-1)==p`. Handles are 16 bytes
(`types.h`: `struct Entity { uint64_t a, b; }`), so each one is **2 cells**. A bool result is `ret[0] & 0xFF`.

ViceHook source (0x000NULL/vicehook, `src/core.h:20-26`, `src/core.cpp`):
```c++
struct NativeContext { uint64_t* args; uint64_t* ret; int32_t argc; int32_t retc; };
using Handler = void (*)(NativeContext*);
```
- **Binding** (`core.cpp:164-200`, `scanNatives`): every handler starts with `cmp dword [rcx+10h],0` (`83 79 10 00`)
  followed by a `js` to a cold block that does `mov r64, imm64 <native id>`. Reading the immediate binds all 6,820 natives
  without a table. The handler RVAs we need are already known (below), so we don't need this scan.
- **Waiting for the image**: own thread, `findGameImage()` every 100 ms (`core.cpp:631-640`; it matches
  `larp-image-*`, `victory-image-*`, or the PDB name). It hooks **after** the title is running, with MinHook.
- **Tick hook** (`core.cpp:332-445`, `636-662`): MinHook detour on the PLAYER_PED_ID handler (RVA 0x4504480). Its
  comment says nearly every game script calls it every frame (about 100k call sites in 722 programs).
  ```c++
  void hkPlayerPedId(NativeContext* ctx) {
      bool idle = false;
      if (ctx->argc >= 0 && g_ticking.compare_exchange_strong(idle, true)) { t_ours = true; tickGuarded(); ... }
      g_origPlayerPedId(ctx);
  }
  ```
  `onTick()` calls the `GET_FRAME_COUNT` handler and runs at most once per frame. It also "elects" one game
  script thread (`GET_ID_OF_THIS_THREAD`) over 60 frames, because ped/entity flags *set* by natives belong to the
  calling script thread. Read-only queries don't need the election. It is wrapped in `__try/__except`.
- **Calling** (`core.cpp:744-768`): `NativeContext ctx{g_args, g_ret, g_argc, 4}; handler(&ctx);`, inside SEH,
  only when `GetCurrentThreadId() == g_tickThread`.
- After hooking, ViceHook rebinds PLAYER_PED_ID to the trampoline, so plugins' own calls skip the detour (L661).

palmhook (Rust, `crates/palmhook-host/src/hook.rs`, `sites.rs`; `crates/palmhook/src/scarlett.rs`) works the same way:
```rust
#[repr(C)] pub struct NativeContext { pub args: *mut u64, pub results: *mut u64, pub status: i32, reserved: [u32; 11] }
type Wrapper = unsafe extern "win64" fn(*mut NativeContext);
```
- Tick site: PLAYER_PED_ID 0x4504480, **14-byte prologue** (`sites.rs:58-66`, checked by an FNV hash). It detours with a 14-byte
  absolute jump and calls the trampoline **first**, then ticks (`hook.rs:282-294`). A thread-local `IN_TICK` guards
  against our own PLAYER_PED_ID calls recursing.
- Frame gate: calls the lock-free `GET_GAME_TIMER` handler (0x3E85810) and ticks when the value changes. An atomic
  `TICKING` flag keeps two title threads from ticking at once (`hook.rs:300-334`). There is no thread election.
- Arg/result specs (`scarlett.rs`): `PlayerPedId 0x04504480, 0 -> 2` (L137), `IsPedSittingInAnyVehicle
  0x04BF6260, 2 -> 1` (L929), `IsPedOnFoot 0x04BD1280, 2 -> 1` (L920), `GetVehiclePedIsUsing 0x04BF5050, 3 -> 2,
  [0x00: Arg, 0x10: Int(0)]` (L229), `GetEntitySpeed 0x03C0A900, 2 -> 1` (L148, the result is an f32 in the low 4 bytes),
  `GetSeatPedIsUsing 0x04BF4CF0, 2 -> 1` (L319), `IsPedInAnyVehicle 0x04BF5E90, 5 -> 1, (ped,0,0,1)` (L153).
  Buffers: 16 arg cells, 4 result cells. `status` (ctx+0x10) must be 0, because a negative value makes the handler write its own hash.

Prologue bytes from the cached image (each is followed by the `js` to the id block):

| Handler | RVA | First bytes |
|---|---|---|
| PLAYER_PED_ID | 0x4504480 | `56 57 53 48 83 ec 30 83 79 10 00 48 89 ce` then `78 37` (14 bytes, no RIP-relative) |
| GET_FRAME_COUNT | 0x3E85700 | `56 48 83 ec 20 83 79 10 00 48 89 ce 78 14 e8 ..` |
| GET_GAME_TIMER | 0x3E85810 | `56 48 83 ec 20 83 79 10 00 48 89 ce 78 14 e8 ..` |
| GET_ID_OF_THIS_THREAD | 0x4468FF0 | `56 57 48 83 ec 28 83 79 10 00 48 89 ce 78 2b` |
| IS_PED_SITTING_IN_ANY_VEHICLE | 0x4BF6260 | `56 57 48 83 ec 38 83 79 10 00 48 89 ce 78 3c` |
| IS_PED_ON_FOOT | 0x4BD1280 | `56 48 83 ec 30 83 79 10 00 48 89 ce 78 56` |
| GET_VEHICLE_PED_IS_USING | 0x4BF5050 | `56 57 48 83 ec 38 83 79 10 00 48 89 ce 78 6a` |
| GET_ENTITY_SPEED | 0x3C0A900 | `56 57 48 83 ec 38 83 79 10 00 48 89 ce 78 45` |
| gearbox update | 0x5199C60 | `41 57 41 56 41 55 41 54 56 57 55 53 48 81 ec 58 01 00 00` (matches Manual-6 SPEC) |

VISE docs (letilav0/VISE, via code search) say `GET_FRAME_COUNT` just reads the global at 0x14ABBEF44 (RVA
0xABBEF44). A raw read from any thread can stand in for a frame counter.

## 3. Manual-6 and `set_in_vehicle`

- `src/manual_gearbox/mod.rs:250-281`: `set_in_vehicle(fn() -> Option<bool>)` stores a callback. `driving()`
  returns false when it says `Some(false)`. L325, 634, 646 gate on it. **The producer is not in this repo.** `extras/`
  is a D3D12 gauge (`larp-gauge`, whose README says larp reads `GET_ENTITY_SPEED` "twenty times a second in the game's
  script tick"). `patches/` is a VIctory integration diff with no in-vehicle code.
- The producer was in jackonick's larp fork `jackonick/Leonida`, which is now **DMCA-blocked** (HTTP 451, Take-Two,
  2026-11-24). It cannot be recovered.
- What we do know (SPEC.md "In a vehicle"): `IS_PED_SITTING_IN_ANY_VEHICLE && IS_PED_ON_FOOT == false` (both must agree).
  `GET_VEHICLE_PED_IS_USING` and `IS_PED_IN_ANY_VEHICLE(…,0 flags)` keep reporting the car after you get out.
  Kerosene's driver test uses `IS_PED_IN_ANY_VEHICLE` with flags 0, the case SPEC says misreports on foot.

## 4. Vehicle → gearbox (`rcx` of 0x5199c60)

No repo documents it. Kerosene's vehicle notes cover the creation block, mod kits and parts. VODKA covers the seat
component, model info and tags. Manual-6 covers only the gearbox fields (`+0x08` points to the handling data, shared per model).
I looked for a direct `call 0x1451998f0` in the first 0x3000 bytes of the drivetrain update 0x145198890 and found none
(it is probably reached through a jmp or an indirect call), so I couldn't read a static offset from the call site.

**Proposed one-time calibration** (debug build, a few minutes of driving). VODKA's reads give the player's
CVehicle `V` and handle `H`. In the gearbox hook, for calls while seated as driver with RT partly pressed and the throttle
matching (strong evidence, so `G` is almost certainly the player's), test these relations and log the first stable hit:
1. **Callee-saved register / stack slot at entry**: the drivetrain update runs per vehicle, so `V` (or `V` plus a small
   delta) is probably still in rbx/rsi/rdi/rbp/r12-r15 or in a slot of the caller's frame. The Manual-6-style thunk
   already saves the registers. If one holds `V` reliably, matching becomes a register compare on every call, which is exact and cheap.
2. **Constant offset**: `G - V` in [0, 0x8000) and the same across vehicles.
3. **Pointer in CVehicle**: scan `V .. V+0x3000` for a qword `== G` or pointing just below it (`G - k`, k < 0x400).
4. **ECS component**: for each comp id `< stride` of the vehicle table (`VEH_COMP_*`, or the registry entry for
   `(H>>17)&0x1f`), get `(comp, elem_size)` with `ecs_slot_with_size(H & 0x1ffff, …)` and check
   `comp <= G < comp + elem_size`. Then `G = comp(H, c) + (G - comp)` is exact for any vehicle.
Hard-code the relation only after it holds on 3+ different vehicles (car, bike, a re-spawned car).

Until that works, use a cheap filter: compare `G+0x08` (the handling pointer) with the player's vehicle model. All cars
of the player's model qualify, but on foot (seat None) nothing does.

## 5. Recommendation for our standalone DLL

### Phase 1 (recommended, needs no new hook): port VODKA's memory-read seat detection
- After the title image is mapped (we already wait for `larp-image-*`, TimeDateStamp 1794606036), store `base`.
  Before enabling, check a few bytes: e.g. gearbox prologue as now. Optionally check the PLAYER_PED_ID bytes above,
  as a build fingerprint only.
- Write our own `player_vehicle() -> Option<(veh_ptr, veh_handle, is_driver, veh_type)>` with the exact chain from §1a:
  `in_play` → `LOCAL_PLAYER` → `+0x9c` handle → ped comp 0x47 (`flags & 0x20`, `+0x898`), fallback 0x46 → type byte
  `+0x30 == 2` → driver check via the seat component → model type.
- Poll it every 50 ms on **our own thread**, the same way VODKA polls from its pad thread. Publish to atomics
  (`SEATED_DRIVER: bool`, `PLAYER_VEH: u64`, `PLAYER_VEH_HANDLE: u32`). In the gearbox hook (physics thread), only read
  these atomics. Don't do ECS walks per gearbox call.
- Debounce: require 2 consecutive samples (~100 ms) before switching seated↔on-foot, and clear the latched gearbox at
  once when `PLAYER_VEH` changes or becomes 0.
- Gating: when not `SEATED_DRIVER`, never latch and release any latched car. Exclude wheelchair (tag check) and
  boats/aircraft (model type) if the wheel mod is for land vehicles.
- Then run the §4 calibration so `rcx == player's gearbox` becomes exact instead of RT-guessing.

What can go wrong:
- **Read races**: entities can be freed or pools moved while we read. VODKA lives with this using `ptr_ok` checks.
  We should copy every `ptr_ok`, bound check and type-byte check, and could also wrap the walk in SEH (the `microseh`
  crate, or a vectored handler limited to our walk) so a stray AV turns into "unknown" instead of a crash.
- **Build lock**: every RVA/offset is 1.0.2.1 only. Refuse to run on another TimeDateStamp.
- **Transitions**: during enter/exit the in-vehicle bit and the driver seat may disagree for a few frames. Debounce.
- **Speed is not covered**: no repo documents a velocity offset. Use phase 2 or derive speed from the gearbox
  (engine rad/s ÷ ratio, unitless but monotonic).

### Phase 2 (optional): native tick, for `GET_ENTITY_SPEED` and a native cross-check
Use the proven ViceHook/palmhook pattern on 1.0.2.1:
- **Hook**: PLAYER_PED_ID handler, RVA **0x4504480**, verify the 14 bytes `56 57 53 48 83 ec 30 83 79 10 00 48 89 ce`.
  Relocate them into a trampoline (no RIP-relative operands) and patch a 14-byte `FF 25 00 00 00 00 <abs64>`, as palmhook does.
  We hook while title threads are running (like ViceHook), so either suspend the other threads while patching (MinHook
  style, e.g. the `minhook` crate) or patch in an order that keeps it safe.
- **Detour body**: call the trampoline first. Then, if `ctx.status >= 0`, not re-entrant (a thread-local flag), and
  `CAS(TICKING,false,true)` succeeds, check the frame counter (`*(base+0xABBEF44)`, or call `GET_FRAME_COUNT` 0x3E85700). Do the queries
  only when ≥50 ms have passed:
  ```rust
  #[repr(C)] struct Ctx { args: *mut u64, res: *mut u64, argc: i32, retc: i32, _pad: [u32; 10] }
  // PLAYER_PED_ID: 0 args -> 2 result cells (ped handle a,b)
  // IS_PED_SITTING_IN_ANY_VEHICLE / IS_PED_ON_FOOT: args [a,b] -> res[0] & 0xFF
  // GET_VEHICLE_PED_IS_USING: args [a,b,0] -> res[0..2] vehicle handle
  // GET_ENTITY_SPEED: args [veh_a, veh_b] -> f32::from_bits(res[0] as u32), m/s
  ```
  Use zeroed 16-cell arg and 4-cell result buffers, `argc` = number of cells pushed (≥0), and run each handler under SEH.
  Seated = `sitting && !on_foot`. Speed = `GET_ENTITY_SPEED(GET_VEHICLE_PED_IS_USING(ped,0))`, but only while seated.
  Publish the results to atomics.
- **Thread rules**: call handlers only from inside this detour (a game script thread). Never call them from our own
  thread or from the gearbox/physics hook. Read-only queries need no ViceHook-style thread election. Election only
  matters for natives that set per-script flags.
- **What can go wrong**: (1) **ViceHook/Kerosene installed next to us** hook the same handler. Two inline hooks can
  stack only if each one relocates the other's jump correctly. MinHook can relocate our `FF 25` (RIP-relative), and we
  would have to relocate its `E9 rel32` if it went first. Safer: detect a non-matching prologue and fall back to phase 1 only.
  (2) Paused game or menus mean no script ticks, so the values go stale. Timestamp them and treat old ones as unknown.
  (3) A panic must not unwind across `extern "win64"`, so use `catch_unwind` or abort. (4) Keep the work tiny: this
  runs inside a game script, on a job-system worker thread.

### Why this order
Phase 1 reuses code VODKA ships for exactly this build and calls from a non-game thread every 8 ms. It adds no
inline hook that could clash with ViceHook, and it already returns the **vehicle pointer**, which the native route
only gives as an opaque handle. That pointer is also the key to the exact gearbox match (§4). The native tick
(phase 2) is also proven (ViceHook under larp/VODKA, palmhook), but it adds a hook on a busy shared site. Only speed needs it.
