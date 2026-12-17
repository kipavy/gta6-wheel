# Boats (build 1.0.2.1, VODKA)

Measured in game on 2026-12-17 (a Como / `dinghy`, open sea then a beach), from the vehicle's entity matrix only
(`ENTITY_MATRIX`, the one the speed and the impacts already use). No new offset, no hook.

| State | Height (z) range over 1 s | Forward.z (pitch) range over 1 s |
|---|---|---|
| Open sea, under way | 0.2 - 1 m | 0.05 - 0.2 |
| Afloat, stopped, calm water near a beach | 0.01 - 0.02 m | 0.007 - 0.03 |
| Scraping the bottom at speed | 0.01 - 0.06 m per 0.5 s | 0.001 - 0.015 per 0.5 s |
| Beached, stopped or creeping | 0.00 - 0.01 m | 0.000 - 0.001 |

- "Aground" is the bow and the height holding still over 0.5 s.
- Jumps show as a fall of several m/s on z (up to 7 m high seen).
- The existing impact detector works unchanged in a boat (a pole, the shore).
- x/y jump when the game rebases its origin; z does not. Speed samples can spike (300 km/h seen).
