# gta6-wheel

Steering wheel support for **GTA VI story mode** on **[VODKA](https://github.com/skuza-oss/vodka)**: direct wheel
input, three pedals, H-shifter with clutch, and force feedback. One file dropped into `VODKA\mods`.

> **Status: in development (December 2026).** Confirmed in game with a pad (fake-wheel mode): gear changes and the
> clutch (test pilot 8/8), holding at a stop, per-vehicle steering lock and mass, the SDL and XInput input paths,
> impact detection and the game's slow motion, direct 1:1 steering, auto-drive detection and passenger impacts. Not yet
> confirmed: force feedback on a real wheel. v0.4.0 (in-game menu, tyre and surface feel, flat tyres, road feel from the suspension) is published as a pre-release; v0.4.1 finds the game window when it is not named `larp` (no wheel input and no menu before, seen on VODKA 0.7.1); v0.5.0 turns the steering wheel drawn in the cabin with yours, degree for degree (the driver's arms still twist past about 135°); v0.5.1 holds at a stop with the handbrake (A) instead of a gesture (RB) and adds neutral to the paddles; v0.6.0 stalls the engine with the clutch and adds rain, puddles and water to the force feedback; v0.7.0 adds boats. Version française plus bas.

> **No game files.** You need your own copy of GTA VI (Xbox Series build 1.0.2.1). Story mode only, never online.

<p align="center"><img src="docs/menu.png" alt="In-game settings menu (Home key)" width="360"></p>
<p align="center"><em>The in-game settings menu (Home, or hold View + Menu on a pad).</em></p>

## Features

### Install and compatibility
- **One file** (`gta6_wheel.dll`) in `VODKA\mods`; delete it to uninstall. No VODKA fork: official VODKA updates keep
  working.
- Checks the game's code before hooking it; on another game build the affected feature turns itself off instead of
  crashing the game.
- Works with **any DirectInput wheel** with its driver (PXN, Fanatec, Logitech, Thrustmaster, Moza…). Tuned and tested
  on a **PXN V99** only.

### Steering and pedals
- Wheel read directly (PC mode), at full precision. **No dead zone**: the car reacts to the smallest correction.
- Adjustable wheel rotation (900° by default) and steering lock.
- **Three analog pedals**: throttle, brake, clutch; a small rest dead zone ignores Hall-sensor noise.
- Wheel buttons can be mapped to any pad button (horn, camera, exit vehicle…).
- **Active only in the driver's seat of a car** (read from game memory, as VODKA does): on foot, as a passenger,
  the wheel also steers boats (throttle ahead, brake astern, with waves and scraping in the force feedback); on a bike or aircraft it sends nothing, and your pad / keyboard work as usual.

### Gearbox (built on [Manual-6](https://github.com/jackonick/Manual-6))
- Drives the **game's own gearbox**: its shift timing, torque cut, rev limiter and engine braking.
- **Three modes**, switched with a wheel button combo:
  - **H-shifter + clutch** (default): lever position = gear (R, 1–6); lever in neutral = neutral.
  - **Sequential**: paddles up/down, with neutral between 1st and reverse (1 ↔ N ↔ R): down from 1st is neutral,
    down from neutral at a near standstill is reverse; up from neutral is the lowest gear the speed allows.
  - **Automatic**: stock gearbox; a paddle press switches to sequential, like real cars.
- Clutch pedal past an adjustable point frees the engine. Optional "clutch required": no clutch, no gear.
- Over-revving downshifts are refused (neutral + a jolt in the wheel). Mission gear limits are respected. Only your
  car is affected.
- **Pedals follow the gear** (H-shifter and sequential, as in ikt's GTA V manual transmission mod): in reverse the
  **throttle drives backward** and the brake brakes only while rolling back; in a forward gear or neutral the brake
  brakes while rolling forward (and, on a slope, while rolling back) but never at a standstill, so **braking to a
  stop never backs the car up** (the stock game reverses on the brake at a standstill); the brake lets go a tenth of
  a second before the stop. **At a stop the brake holds the car with the handbrake** (as if pressing the pad's A, the handbrake in GTA VI)
  and, in a forward gear or neutral, also cuts the drive as the clutch would (the gear stays engaged; the handbrake
  alone does not hold every car at idle), until you release the brake or press the throttle: the car stays put on a
  slope or at a light, never creeps and is never backed up by the brake. It takes over where the brake lets go
  (2 km/h). Automatic and electric cars keep the stock pedals.

### Force feedback
- Centering spring that gets stronger with speed; damping heavy when parked, lighter when moving.
- The game's rumble (impacts, kerbs) as shakes in the wheel.
- Forces released instantly on Alt-Tab; unplugged wheel retried every 3 s, no crash.
- **Road feel** (`road_feel`, 0 to 2, default 1; in the menu under Tyres & road): the road through the steering,
  from the game's own suspension. A bump or a kerb under one front wheel is a short kick toward that side (left
  front: to the left), under both front wheels a short thud; a light grain on asphalt and a grain of its own for
  each surface off the road (grass soft, dirt rougher, undergrowth strongest; their strength from `surface_feel`).
  Stronger with speed, nothing when stopped. `road_feel = 0` leaves the force feedback as before.

### Settings and diagnostics
- `gta6_wheel.ini`, created on first start and **re-read while you play** (save, applied within half a second).
  Every setting, including the button mappings (`buttons`, `shifter`, paddles, combos), is described in
  [dist/README.md](dist/README.md#settings-gta6_wheelini) (also shipped with each release).
  Invalid values fall back to defaults with a warning in the log.
- **Probe mode** logs every axis and button, to set up any wheel without code.
- **Kerosene**: works alongside (checked in game). Kerosene re-hooks XInput every ~10 s and calls through the mod's
  hook; the mod leaves it in place while its own hook is still called, and puts itself back (at most once per 5 s)
  only if it stops being called.
- `gta6_wheel.log`: car link, car found, gears (and `gear count now N` if the car's gear count or allowed range changes; a gear above the highest allowed is held in the highest allowed, logged once per request), wheel found/lost…
- **Fake wheel mode**: a pad + keyboard stand in for a wheel, for testing without one (gear-mode key: `fake_mode_key`,
  Insert by default). Gears on the top-row keys or the **numpad** (NumLock on): 1-6, 0 neutral, 9 reverse; the
  H-pattern drives as an automatic until you press one (after the test pilot: neutral, as it left the car). While driving, the pad is **passed through** to the game:
  left stick X steers, triggers are the pedals, LB is the clutch; everything else (left stick Y, right stick,
  d-pad, buttons) works as usual (camera, minigames). Keyboard driving (in the car): U gas, N brake, Y / O steer
  left / right (40%).

### Known limits
- **Input path** (`input_path`): VODKA keeps reading pads through SDL3 (`auto`, the default). The mod
  wraps the SDL3 gamepad functions VODKA binds (a `GetProcAddress` hook on `vodka.exe`): while you drive, the wheel
  is one more SDL gamepad ("gta6_wheel virtual wheel") and the real pads' left stick X and triggers (and left stick Y with a real wheel; LB in fake
  wheel mode) read 0. A DualSense / DualShock 4 is read by VODKA's own HID reader in its default PlayStation mode: it
  keeps working but cannot be muted. If VODKA uses XInput instead, the XInput hooks carry the wheel;
  `input_path = xinput` forces that (points `LARP_SDL_PATH` at an empty folder, `gta6_wheel_nosdl`). `keep_sdl` is
  deprecated. With `LARP_DUALSENSE=native` and a PlayStation pad connected, VODKA drops every other pad (the log
  warns).
- Steering is direct 1:1 by default (`steer_direct = 1`, with the per-vehicle lock): no game smoothing.
  `steer_direct = 0` goes back to the game's own steering (its virtual stick and smoothing), read at start.
- Pedals have 256 steps.
- Electric cars: steering, pedals and force feedback work, but no gearbox (they have none); the log says so as soon
  as you get in. In other cars the gearbox is taken over **the moment you get in**: the mod follows your vehicle to
  its own gearbox in the game's memory (an exact link, nothing to do, no other car is ever touched). Fallback, only
  if that link fails (another game build): your car is recognised by its throttle, after about a quarter second of
  part throttle (or, with a pad, RT pressed fully and let go a few times).
  A parked car stays controlled while you stay at the wheel: the game stops updating its gearbox (`car parked`), and
  it picks up again as soon as the car moves (`car awake`); the test pilot can start then too.

### Done (up to v0.7.0)
- Boats: steering, waves in the helm, slams, a rumble when the hull scrapes the bottom.
- Clutch stall; rain, puddles and water in the force feedback; the cabin steering wheel turning with yours.
- Direct wheel input, three pedals, H-shifter / sequential / automatic on the game's own gearbox, holding at a stop.
- Steering lock per vehicle, direct 1:1 steering (`steer_direct`), a heavier wheel for heavier vehicles.
- Directional impacts (also as a passenger), auto-drive handling, the game's slow motion.
- Pads through SDL3 (`input_path = auto`), with XInput as a fallback.
- Tyre feel (aligning torque, light when the front slides), surface feel, flat tyres, road feel from the suspension.
- In-game menu (Home), in French and English.

### Next
- Force feedback confirmed on a real wheel (PXN V99, mid-January), then tuning from that test.
- Road feel ([issue #1](https://github.com/kipavy/gta6-wheel/issues/1), still open): to check and tune on the real wheel.
- Ready-made settings for other wheels; maybe other ports (LarpCity, ReVIctory) and the official PC release.

## Building

Built by GitHub Actions on every push (`windows-latest`, stable Rust); download the `gta6_wheel` artifact. Workspace:
`crates/wheel-core` (wheel input, settings, gearbox modes, force-feedback model), `crates/game-gta6-xbox-1021` (game
hooks), `crates/port-vodka` (the DLL).

### Test pilot (development)

`autotest = 1` in `gta6_wheel.ini` turns on a built-in test drive; it is off by default, and nothing of it is read
or logged while off. Sit in the driver's seat of a car whose gearbox is taken over (the log said `car found`),
**stopped on a straight, empty road with the wheel centred** (within 0.03 of the range; the steering stays centred), and press `autotest_key` (**Delete** by default,
same key names as `fake_mode_key`; Delete is bound by neither VODKA (F5-F10, `[`, `]`), Kerosene under VODKA (F2,
F3, F4, F11, F12) nor ViceHook (`~`, Insert); F7 is VODKA's first-person view). The pilot then drives through the
same path as the driver (an H-pattern gear and the pedals, routed by gear), in fake-wheel and real-wheel mode, and
logs one line per step in `gta6_wheel.log`:

| step | drives | passes when |
|---|---|---|
| a | 1st, throttle 0.5 until 20 km/h | gear 1 shown at 20 km/h |
| b | 2nd, throttle 0.5 for 2 s (or until 35 km/h) | gear 2 shown; `SKIP` (neither pass nor fail) when the car allows fewer than 2 forward gears |
| c | brake 1.0 to a stop; 1.5 s window from under 2 km/h (the handbrake holds, R13) | never below -1 km/h (no reverse; it may rock back a little on the handbrake), under 2 km/h throughout, stopped (< 0.5 km/h) and not speeding up at the end |
| d | neutral, then throttle 1.0 for 1 s from when N shows | revs rise (+300 rpm or +15%), under 2 km/h |
| e | 1st at a standstill (downshift test skipped) | gear 1 shown, under 2 km/h |
| f | reverse, throttle 0.4 until -5 km/h | gear R shown, no gear change once R is shown (no R/1 flapping) |
| g | brake 1.0 to a stop; 1 s window as in c | never above +1 km/h (no forward lurch), stopped at the end |
| h | brake 1.0; 1st, then neutral 0.5 s, then control back to you | gear 1 shown, then N shown 0.5 s with no other gear change (a real N: 1st engaged under it), under 2 km/h throughout; after the test that neutral is kept in every gear mode until your first input (a pedal, the wheel, a button, a shift or paddle) |

`autotest: step <x> PASS|FAIL (<measured>)` per step, then `autotest: summary n/8 PASS` (`n/7 PASS (skipped: b)` when b is skipped). The test stops at once
(every input released, normal control back) when you touch anything (a pad button, stick or trigger, the wheel, a
pedal, the wheel turned over 0.02 of the range after the first 300 ms, any key or mouse button, the trigger key
again), leave the seat, the gearbox link changes, the window loses
focus, the matrix speed is distrusted, the speed passes 40 km/h, or a step takes over 8 s. The throttle waits until
the step's gear is shown. A key that does not start it logs `autotest: refused:
<why>` (moving, no gearbox, not a car…).

## Support

Enjoying the mod? A coffee helps keep it going:

<a href="https://ko-fi.com/kipavy"><img src="https://ko-fi.com/img/githubbutton_sm.svg" alt="Support on Ko-fi"></a>

## Credits

- [Manual-6](https://github.com/jackonick/Manual-6) by jackonick: gearbox hook and game research (GPL-3.0).
- [wheel-support](https://github.com/ChuangHoward902/wheel-support) by ChuangHoward902: DirectInput force feedback
  (GPL-3.0).
- [VODKA](https://github.com/skuza-oss/vodka) and the VIctory family of runtimes; the player-vehicle detection is
  ported from VODKA's seat detection (GPL-3.0).
- ikt's *Manual Transmission & Steering Wheel Support* for GTA V, as the model for force feedback.
- Rev shift LEDs: Logitech report from the Linux kernel's `hid-lg4ff` and
  [new-lg4ff](https://github.com/berarma/new-lg4ff); MOZA messages ported from Wheel Bridge (GPL-3.0), which credits
  [Monocoque](https://github.com/Spacefreak18/monocoque) and [Boxflat](https://github.com/Lawstorant/boxflat).

## License

GPL-3.0-or-later.

---

## En bref (français)

Mod volant pour GTA VI (mode histoire) sur VODKA, **en développement**. Confirmés en jeu à la manette (mode faux volant) : les vitesses et
l'embrayage (pilote d'essai 8/8), le maintien à l'arrêt, le braquage et la masse de chaque véhicule, les entrées SDL et
XInput, la détection des chocs, les ralentis du jeu, la direction 1:1, la conduite automatique et les chocs en passager. Reste à
confirmer : le retour de force sur un vrai volant. La v0.4.0 (menu en jeu, ressenti des pneus et du sol, crevaisons, ressenti de la route d'après la suspension) est publiée en pré-version ; la v0.4.1 trouve la fenêtre du jeu quand elle ne s'appelle pas `larp` (avant : ni volant ni menu, vu sous VODKA 0.7.1) ; la v0.5.0 fait tourner le volant affiché dans l'habitacle avec le vôtre, degré pour degré (les bras du conducteur se tordent encore au-delà d'environ 135°) ; la v0.5.1 tient la voiture à l'arrêt avec le frein à main (A) au lieu d'un geste (RB) et ajoute le point mort aux palettes ; la v0.6.0 fait caler le moteur à l'embrayage et ajoute la pluie, les flaques et l'eau au retour de force ; la v0.7.0 ajoute les bateaux.

- Un seul fichier à copier dans `VODKA\mods`, compatible avec les mises à jour de VODKA.
- Pour les volants à retour de force (réglé pour le PXN V99 ; Fanatec, Logitech, Thrustmaster… devraient marcher).
- Direction sans zone morte, 3 pédales (embrayage compris).
- Boîte manuelle : levier en H + embrayage, palettes ou automatique. En boîte manuelle, la marche arrière se conduit
  à l'accélérateur et le frein ne fait plus reculer la voiture à l'arrêt.
- Retour de force : rappel au centre selon la vitesse, vibrations sur les chocs.
- Ressenti de la route (`road_feel`, 0 à 2, 1 par défaut ; dans le menu, rubrique Pneus et route) : d'après la
  suspension du jeu, une bosse ou une bordure sous une roue avant donne un bref coup de volant de ce côté (avant
  gauche : vers la gauche), sous les deux roues avant un bref choc sourd ; un grain léger sur l'asphalte et un grain
  propre à chaque terrain hors route. Plus fort avec la vitesse, rien à l'arrêt ; `road_feel = 0` : le retour de
  force comme avant.
- Réglages dans un fichier `.ini` modifiable en jeu ; chaque réglage, dont les boutons (`buttons`, `shifter`,
  palettes, combinaisons), est décrit dans [dist/README.md](dist/README.md#réglages-gta6_wheelini) (aussi joint à
  chaque release).
- Fait (jusqu'à la v0.4.0) : braquage par véhicule, direction 1:1 (`steer_direct`), volant plus lourd selon la masse,
  chocs directionnels (aussi en passager), conduite automatique, manettes via SDL3 (XInput en secours), ressenti des
  pneus et du sol, crevaisons, ressenti de la route, menu en jeu (Origine) en français et en anglais.
- Limites : une manette PlayStation reste lue par VODKA lui-même (le mod ne peut pas couper son stick ni ses
  gâchettes en conduite) ; pédales sur 256 pas ; pas de boîte pour les voitures électriques (elles n'en ont pas).
- Ensuite : confirmer le retour de force sur un vrai volant (PXN V99, mi-janvier) et l'ajuster, dont le ressenti de
  la route ([issue #1](https://github.com/kipavy/gta6-wheel/issues/1), encore ouverte) ; réglages prêts pour d'autres
  volants ; peut-être d'autres portages (LarpCity, ReVIctory) et la version PC officielle.

Le mod vous plaît ? Un café aide à le faire avancer : [ko-fi.com/kipavy](https://ko-fi.com/kipavy)
