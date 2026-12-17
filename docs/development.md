# Development

Built by GitHub Actions on every push (`windows-latest`, stable Rust); download the `gta6_wheel` artifact. Workspace:
`crates/wheel-core` (wheel input, settings, gearbox modes, force-feedback model), `crates/game-gta6-xbox-1021` (game
hooks), `crates/port-vodka` (the DLL). Game research notes: [research/](research/).

## Test pilot (development)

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

