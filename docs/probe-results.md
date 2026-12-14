# Probe results (Task 1), 2026-12-13

Run on Killian's PC: VODKA v0.7.0, GTA VI Xbox Series 1.0.2.1, Kerosene/ViceHook installed, drove a car.

- **Load time**: `gta6_wheel.dll` is loaded ~2 ms after process start, before the title image (mapped at ~1 s).
  So `game::install()` must poll until the image appears (it does, per plan).
- **Title image**: NOT at `0x140000000`. VODKA maps the title as a DLL from its cache:
  `VODKA\cache\images\larp-image-<hash>.dll`, relocated (seen at `0x7ffdd23a0000`). Its PE header has
  preferred base `0x140000000`, `SizeOfImage = 0xb06d000`, `TimeDateStamp = 1794606036` (the 1.0.2.1 build), and the
  gearbox prologue `41 57 41 56 41 55 41 54` is at RVA `0x5199c60` (checked in the cached file).
  Other `larp-image-*.dll` modules are small system-DLL images (base `0x180000000`); ignore them.
  `0x140000000` itself becomes readable at ~5 s but holds no image (zeros): never use it.
  → `image::base()`: enumerate loaded modules, pick the one whose mapped PE header has `TimeDateStamp == 1794606036`
  (and `SizeOfImage == 0xb06d000`), then verify the prologue at `base + 0x5199c60`.
- **XInput**: `vodka.exe` imports `XInputGetState` and `XInputSetState` from `xinput1_4.dll` through its normal
  import table (no delay-load). At start the slots point into `VODKA\xinput1_4.dll` (Kerosene's ViceHook loader
  proxy); by 120 s both slots point to trampolines in private memory (`0x1fce2b30000`, `0x1fce4530000`), i.e.
  something (ViceHook / Kerosene) re-patches the same IAT slots after start.
  → our hook must chain: save whatever the slot holds when we patch and call it; and must survive being
  re-patched after us (ViceHook presumably saves our pointer as its "original"). Re-check the slot periodically
  and log if it no longer points to us. The brother has no Kerosene, so the simple case is the main target.
- **Window**: top-level window class `larp`, title `larp`, 2560x1440, found at ~6 s.
