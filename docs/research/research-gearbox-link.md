# Research: the player's vehicle → its gearbox (build 1.0.2.1, image `larp-image-b99f876b74d4a77f.dll`)

Date: 2026-12-13. Read-only static analysis of the cached title image (TimeDateStamp 1794606036, preferred base
0x140000000, `.text` file offset = RVA − 0xc00). No disassembler was available: call/jmp/lea targets were found with
small Node scripts (node was already installed; nothing was installed), and the short sequences below were decoded by hand
(opcode, ModRM and displacement checked for each instruction quoted). All addresses are **RVAs**; at runtime use mapped base + RVA.

## TL;DR: the link is static and deterministic

```
O  = vehicle ECS component 0x32 of the vehicle's handle   (VEH_COMP_STRIDE/MAP/POOLS: the tables player.rs uses for comp 0x0d)
     check: (*(O+0x08) & !0xf) == V                       (a tagged pointer back to the CVehicle; the game reads its +0x9c handle)
S  = *(O + 0xc0)                                           (the vehicle's drivetrain-sim object, heap, 0x4360 bytes)
     check: *(S + 0x00) == base + 0x61fa1c0                (its vtable)
G  = *(S + 0x30d8)                                         (= *(S+0x2e30 + 0x2a8): the gearbox, the hook's rcx)
E  = *(S + 0x30d0)                                         (= *(S+0x2e30 + 0x2a0): the engine; at hook entry rbx)
```

This also explains the calibration run: G hangs off a separate heap object, two hops away from the CVehicle (through
an ECS component, then S), so no qword in `V+0..0x4000` points at G or near it, and `G − V` changes with each car.

**Confidence.** Every hop below was decoded, except one: that `rbx` in 0x518c6f0 still holds O when it calls 0x2c47a0
(the function is long and I did not trace every path), and that `rbx` still holds S+0x2e30 when the live caller 0x51332f0
builds its context. One drive with the probe in §4 settles both: it checks the whole chain against the hook's rcx.

## 1. Static call chain (question 1)

### 1a. Who calls the gearbox update 0x5199c60
A scan of `.text` for E8/E9 rel32 targets finds:

| Site | Kind | Containing function (`.pdata`) |
|---|---|---|
| 0x5199945 | `jmp 0x5199c60` (tail call) | wrapper 0x51998f0 |
| 0x5198b80 | `call 0x51998f0` | drivetrain update 0x5198890 |
| 0x026fbeb, 0x5190e2b | `call 0x5198890` | 0x26f7a0 (live and stack-sim paths), 0x5190540 (a stack-only sim) |

**The wrapper 0x51998f0** does `push rsi; sub rsp,0x70`, saves xmm6–9, then `cmp byte [rcx+0xf0],1` and
`cmp byte [rcx+0xf5],1` (the electric branch). On the gear path it restores everything, then `add rsp,0x70; pop rsi; jmp 0x5199c60`.
So **rcx passes through unchanged**, and at our hook entry the stack and the callee-saved registers belong to the
drivetrain update. `[rsp]` = return address **base+0x5198b85**.

### 1b. How the drivetrain update 0x5198890 derives rcx
Prologue: `push r15,r14,r13,r12,rsi,rdi,rbp,rbx; sub rsp,0x178`. Then:

```
5198911  48 89 ce                 mov  rsi, rcx            ; T = context argument, kept in rsi
5198914  48 8b 41 08              mov  rax, [rcx+8]        ; X = T->+8  (wheel count at X+0x64, wheel ptrs at X+0x2e8+8*i)
5198918  4c 63 60 64              movsxd r12, [rax+0x64]
...      (per-wheel loop: r13 = [X+0x2e8+8*i], r14 = [[T+0x10]+0x1110+8*i])
5198a84  4c 8b 76 10              mov  r14, [rsi+0x10]     ; Y = T->+0x10 (the powertrain block)
5198a88  49 8b be a8 02 00 00     mov  rdi, [r14+0x2a8]    ; G = Y->+0x2a8  (gearbox)   -- null → skip
5198a98  49 8b 9e a0 02 00 00     mov  rbx, [r14+0x2a0]    ; E = Y->+0x2a0  (engine)    -- null → skip
5198ab1  48 89 f9 / call ...      (engine call, rdi preserved)
5198ae6  c5 fa 10 6b 34           vmovss xmm5, [rbx+0x34]  ; engine speed now → 5th arg ([rsp+0x20] here, [rsp+0x28] at entry)
5198af6  48 89 f9                 mov  rcx, rdi            ; rcx = G
5198b2c  c5 fa 10 5b 70 / 5198b40 c5 fa 10 53 74   ; xmm3 = [E+0x70], xmm2 = [E+0x74]
5198b70  88 44 24 28              mov  [rsp+0x28], al      ; al = byte [E+0x94] (6th arg)
5198b80  e8 6b 0d 00 00           call 0x51998f0           ; → jmp 0x5199c60
```

**So at hook entry:** `rcx = rdi = G`, `rbx = E`, `r14 = Y`, `rsi = T` (and `[T+0x10] = Y`, `[Y+0x2a8] = G`).

### 1c. What T, X and Y are
- **0x5eb4010** (stack-sim caller of 0x26f7a0): `mov rsi,rcx` (S), `lea rdi,[rsi+0x10]`, `lea rbx,[rsi+0x2e30]`, and later
  `mov [r14],rax(0); mov [r14+8],rdi; mov [r14+0x10],rbx; mov rcx,r14; call 0x51396f0; call 0x26f7a0`.
  So T is a 3-qword context on the stack, `{0, S+0x10, S+0x2e30}`: **X = S+0x10, Y = S+0x2e30**.
- **0x51332f0** (the live caller) does the same: `mov rsi,rcx`, `lea rax,[rcx+0x10]`, `lea rbx,[rsi+0x2e30]`, then builds
  T at `rsp+0xd0 = {[rsp+0x438], r15, rbx}` and calls `0x51396f0` then `0x26f7a0`. 0x51332f0 has no direct caller.
  It is **slot 3 of the vtable at 0x61fa1c0** (`.rdata` qword 0x61fa1d8).
- **The vtable 0x61fa1c0** is stored by the factory **0x1666700**: `mov ecx,0x4360; call alloc; memset 0; lea rax,[0x61fa1c0];
  mov [rsi],rax; mov dword [rsi+0x50],0x1ffff` (an invalid-entity-index sentinel), then it initialises the +0x2e30 block.
  The stack sim 0x24fa420 also stores 0x61fa1c0 into its stack S at `rsp+0x190`.
- **Who owns S: 0x3cf4550** (rcx = O). `rbx = [O+8] & ~0xf; ecx = [rbx+0x9c]` (the vehicle entity and its handle).
  If `[O+0xc0]==0 && [O+0x94]>0`, it does `call 0x1666700; mov [O+0xc0],rax`. If `[O+0xc0]!=0 && [O+0x94]<=0`, it calls
  vtable slot 1 with edx=1 (the deleting destructor) and sets `[O+0xc0]=0`. Afterwards, for each `i < [O+0x94]`,
  it writes S into `[part_i+0x138]` and i into `[part_i+0x140]`.
- **What O is: 0x518c6f0 → 0x2c47a0 → 0x3cf4550**. In 0x518c6f0: `mov rdi,[rcx+8]; and rdi,~0xf` (V), `mov ebp,[rdi+0x9c]`
  (H), `mov ecx,ebp; call 0x515d910; mov rbx,rax` (O), …, `mov rdx,rbx; call 0x2c47a0` (whose `mov rsi,rdx` is O).
  **0x515d910 is the getter of vehicle component 0x32**, decoded in full:
  ```
  mov eax,ecx; and eax,0x3e0000; cmp eax,0x40000; jne → return 0        ; a vehicle handle
  and ecx,0x1ffff; imul ecx,[0xabbdfe4]                                  ; idx * VEH_COMP_STRIDE
  mov rax,[0xabbdff0]; add ecx,0x32; movzx eax,word [rax+rcx*2]          ; VEH_COMP_MAP, comp id 0x32
  cmp rax,0xffff; je → return 0
  mov rcx,[0xabbe000]; imul rax,[rcx+0x328]; add rax,[rcx+0x320]; ret   ; VEH_COMP_POOLS[0x32] {base, elem_size}
  ```
  This is exactly `ecs_slot_with_size(H & 0x1ffff, *VEH_COMP_STRIDE, *VEH_COMP_MAP, *VEH_COMP_POOLS, 0x32)` in player.rs.

Other paths: **0x5190540** runs the drivetrain on a **stack** context, `T = {0, rsp+0x14e0, rsp+0xa0}`, with its gearbox
pointer at `[rsp+0x348]`. **0x24fa420** runs it on a stack S. Both are prediction sims: their rcx is either another
gearbox or, in the worst case, the same pointer. §4 detects either case.

## 2. Answer to question 3 (the ECS registry)
The gearbox **is** reachable through the vehicle ECS tables. It is not in GLOBAL_COMP_REGISTRY (stride 0x238) but in the
per-type vehicle tables at 0xabbdfe4/0xabbdff0/0xabbe000 (the ones VODKA uses for the wheelchair tag comp 0x0d),
**component id 0x32**. The component data does not contain the gearbox or a pointer near it: it holds `+0xc0 → S`, and S
holds `+0x30d8 → G`. A scan "pointer within 0x400 below G" fails at every level, as the calibration found.

## 3. Deterministic `gearbox_of(vehicle)` (poller thread, guarded reads)

Add this to `player.rs`, using the existing `Mem` and `ecs_slot_with_size` and a `Read` (`read_guarded`):

```rust
const VEH_COMP_DRIVETRAIN: u64 = 0x32;
const DT_OWNER: u64 = 0x08;          // tagged ptr (& !0xf) back to the CVehicle
const DT_SIM: u64 = 0xc0;            // → S
const SIM_VTABLE_RVA: u64 = 0x061f_a1c0;
const SIM_ENGINE: u64 = 0x30d0;      // S+0x2e30+0x2a0
const SIM_GEARBOX: u64 = 0x30d8;     // S+0x2e30+0x2a8

pub(crate) struct Drivetrain { pub comp: u64, pub sim: u64, pub engine: u64, pub gearbox: u64 }

fn drivetrain_of(m: &Mem, base: u64, veh: u64, veh_handle: u32) -> Option<Drivetrain> {
    if veh_handle & 0x003e_0000 != 0x0004_0000 { return None; }
    let stride = u64::from(m.u32(base + VEH_COMP_STRIDE)?);
    let (map, pools) = (m.u64(base + VEH_COMP_MAP)?, m.u64(base + VEH_COMP_POOLS)?);
    let (comp, size) = ecs_slot_with_size(m, u64::from(veh_handle & INVALID_HANDLE_IDX), stride, map, pools, VEH_COMP_DRIVETRAIN)?;
    if size <= DT_SIM + 8 || m.u64(comp + DT_OWNER)? & !0xf != veh { return None; }
    let sim = m.u64(comp + DT_SIM)?;
    if !ptr_ok(sim) || m.u64(sim)? != base + SIM_VTABLE_RVA { return None; }
    let gearbox = m.u64(sim + SIM_GEARBOX)?;          // null for vehicles without one
    let engine = m.u64(sim + SIM_ENGINE)?;
    (ptr_ok(gearbox) && ptr_ok(m.u64(gearbox + 0x08)?)).then_some(Drivetrain { comp, sim, engine, gearbox })
}
```

Sanity checks before trusting G: `1 <= *(G+0xd4) <= 16` (gear count), and `*(G+0xe8)` (first gear) inside it. Run this
in the existing 50 ms poller, after `seated()`, only when the player is the driver of a drivable vehicle. Publish
`PLAYER_GEARBOX: AtomicU64` (0 = none) along with the vehicle and handle. If a read races a free, the vtable and handling
checks fail and the result is None for one poll.

**In the hook** this replaces the RT-evidence finder: `if regs.rcx == PLAYER_GEARBOX.load(Relaxed) { player's car }`
is one load and one compare per call. Keep the finder only as a fallback until the link has held on a car, a quad and a
respawned car (§4).

## 4. Probe for one 60-second drive (confirms §1–3; fallback design included)

### 4a. Main probe (no new hook, nearly free)
1. **Poller (runtime thread):** on each change of `(vehicle, handle)` while seated as driver, run `drivetrain_of`, publish
   `PLAYER_GEARBOX`, and log once:
   `link: vehicle {V:#x} handle {H:#x} comp32 {O:#x} sim {S:#x} vtable {ok|bad:<val>} engine {E:#x} gearbox {G:#x} (G-S={±})`.
   If the chain fails, log the first hop that failed: `link: vehicle {V:#x}: comp32 none | owner {x} != vehicle | sim null | vtable {x} | gearbox null`.
2. **Hook (game thread):** read `PLAYER_GEARBOX` once at entry. Count with relaxed atomics (no lock, no format! on the
   game thread): `MATCH += (rcx == G)`, `OTHER += (rcx != G)`. Note in a flag whether `regs.ret == base + 0x5198b85`
   on matching calls (it should be always).
3. **Poller, every 5 s while seated:** log
   `link stats: {MATCH} hook updates hit gearbox_of(vehicle) ({MATCH/5}/s), {OTHER} others, ret ok {bool}; finder gearbox {F:#x} {==|!=} link`.
   Also log one line when the finder first acquires a gearbox: `link: finder acquired {F:#x}, gearbox_of = {G:#x} ({agree|DISAGREE})`.

**Pass:** for each of 3+ vehicles (car, quad, the same car respawned), the `link:` line shows vtable ok, and `MATCH/s`
is around the physics rate (the same order as one other car's updates, around 60–120/s) and non-zero only while driving,
and the finder agrees. **Then** the hook switches to the direct compare.
- **MATCH roughly double another car's rate:** a stack sim (0x5190540 / 0x24fa420) also updates the real G. Then also
  require that rsi not be a thread-stack address (§4b), or accept only one update per frame.
- **MATCH = 0 but the finder works:** the live caller differs. Run §4b once to see where rcx comes from.

### 4b. Fallback probe: callee-saved registers and the stack at entry
The existing thunk saves only the volatile registers. rbx/rsi/rdi/rbp/r12–r15 are untouched when `before` is called,
but compiled Rust may move them before any inline asm reads them. To capture them reliably, add a small `global_asm!`
shim as the `before` routine:

```
probe_before:                 ; rcx = &Regs (from the thunk); rsp ≡ 8 mod 16 here
  push r15; push r14; push r13; push r12; push rbp; push rdi; push rsi; push rbx   ; still ≡ 8 mod 16
  mov  rdx, rsp               ; &Callee {rbx, rsi, rdi, rbp, r12, r13, r14, r15}
  sub  rsp, 0x28              ; shadow space + alignment → ≡ 0 mod 16
  call update_entered_probe   ; extern "C" fn(*mut Regs, *const Callee)
  add  rsp, 0x28
  pop rbx; pop rsi; pop rdi; pop rbp; pop r12; pop r13; pop r14; pop r15
  ret
```

The caller's stack frame begins at `&regs.ret + 8` (shadow slots at +0x00..0x20, the 5th argument at +0x20 from there).
Only when `PLAYER_GEARBOX != 0` (or, without the link, while seated as driver and the finder has a candidate), and at most
one capture every 100 ms (an atomic timestamp CAS), copy `{rcx, Callee, ret, 64 qwords from &ret}` (0x200 bytes) into a
lock-free single-producer ring: 16 slots, each with an atomic sequence number written last. A concurrent writer that loses
the CAS skips the capture. The poller drains the ring. **On the poller thread**, for each sample, classify each value v:
`== V`, `== H` (low 32 bits), `== O`, `== S`, `in [S, S+0x4360)` → `S+off`, `== S+0x2e30` (Y), `== G`, `== E`,
`in V+0..0x8000` → `V+off`, `in thread stack` (`|v - &ret| < 1 MiB`). Expected at entry: `rsi = T` (stack, with
`[T+8] = S+0x10` and `[T+0x10] = S+0x2e30`), `r14 = S+0x2e30`, `rdi = G`, `rbx = E`. Log one line per sample, at most
10 per vehicle:

`probe: rcx {G:#x} ret base+{r:#x} | rbx=E rsi=stack(T:[+8]=S+0x10,[+0x10]=Y) rdi=G r14=Y r15=… | stack: +0x?? =V, +0x?? =S … | S_hook=r14-0x2e30 {==|!=} S_link`

For a 60-second drive, the one result that matters is `S_hook == S_link` on every matching sample. If the chain in §3
fails, the same line shows which register or stack slot holds V, O or S. That gives a reverse link
`vehicle_of(gearbox)`: S from `r14 - 0x2e30` (vtable checked), then O through S's back-reference (S+0x50 starts as
0x1ffff and is likely the owner's entity index, so log `u32 [S+0x50]` against `H & 0x1ffff` too).

## 5. Facts worth keeping
- S (vtable base+0x61fa1c0, 0x4360 bytes) is created and destroyed by 0x3cf4550, depending on `[O+0x94]` (a part count). After
  destruction `*(O+0xc0)` is 0, so `gearbox_of` returns None, never a stale pointer. Recompute on every poll.
- Gearless (electric) gearboxes go through the same G pointer, but the wrapper sends them to 0x24e55a0 (its
  `[G+0xf5]==1` test), so the hook never sees them. `drivetrain_of` still returns G for them: check
  `*(u8)(G+0xf5) != 1` before expecting hook updates.
- Engine E fields used by the call: `+0x34` speed now (rad/s, the 5th argument), `+0x70`/`+0x74` the xmm3/xmm2 arguments,
  `+0x94` byte (6th argument).
- Node helper scripts (scan for rel32 calls, `.pdata` lookup, rip-relative `lea` search, data-section qword search) were written in the
  session scratchpad. They are not part of the repo.
