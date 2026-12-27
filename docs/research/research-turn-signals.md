# Research: the turn signals (build 1.0.2.1, image `larp-image-b99f876b74d4a77f.dll`)

Date: 2026-12-27. Static, read-only analysis; not run in the game by this mod yet. All addresses are RVAs.
Starting point: VISE's notes (https://github.com/letilav0/VISE, MIT), `docs/re-deep/vehicle-paints-cosmetics-1.0.2.1.md`.

| What | RVA | Checked in the image |
|---|---|---|
| SET_VEHICLE_INDICATOR_LIGHTS, script command | `0x4a938a0` | reads the vehicle handle at args+0x00 (16 bytes), `cmp dword [args+0x10],0 / setne dl` (left), `cmp dword [args+0x18],0 / setne r8b` (on), around the vehicles' script lock |
| its body (handle*, left, on) | `0x4a9d340` | resolves the handle (`0xd35050`), picks light group `0xe91d4563` (left) or `0xf9c8d7fc` (right), calls `0x6be10` |
| entity -> 16-byte script handle (entity, out, mode) | `0x2a6520` | GET_PED_IN_VEHICLE_SEAT's body (`0x4aae900`) ends in a jump to it with mode 2 |

- A script command takes `{args*, results*, i32 argc, i32 retc}` and gives up when argc is negative (`js`).
- Called from the GET_GAME_TIMER tick (`tick.rs`), as the engine calls of the stall are (confirmed in game for those).
- x3GPS (https://github.com/Alexr03/x3GPS, `docs/gps-notes.md`) reports the command working in the game, and that setting a signal
  that is already on changes nothing.
- That the game ends a signal by itself after a corner is from a comment in Wheel Bridge's source; not checked here.
