# Logical and device input scenarios

`engine scenario`, `engine profile`, declared verification suites and change
cases share one scenario request. Use logical `actions` for gameplay tests, or
`device_inputs` to test authored `InputMap` wiring. Both use input-boundary indexes
rather than wall time. Missing trailing frames are neutral. `device_inputs`
replaces `actions`; it cannot be combined with a logical playtest recording.

```json
{
  "path": "scenes/main.scene.json",
  "ticks": 120,
  "seed": 1,
  "checkpoint_at": 30,
  "device_inputs": [
    {"sample": {"keys": ["KeyD"]}, "hold": 60},
    {"sample": {}}
  ],
  "assertions": [{"path": "/tick", "op": "eq", "value": 120}]
}
```

Each `sample` is the shared `InputSample`: `keys`, `mouse_buttons`, `mouse_delta`,
`wheel`, `pointer_world`, `pointer_ray` and `gamepads`. Omitted fields use their
neutral defaults. Keys use physical codes such as `KeyD`. Pointer values are
recorded world observations, not screen coordinates; see [pointer input](pointer-input.md).
Headless replay does not create a camera or infer a ray. A gamepad sample contains
`buttons` in 0..1 and `axes` in -1..1. There are at most eight gamepads, 32 buttons
and 16 axes per gamepad; mouse button indexes are 0..7.

A positive `hold` repeats keys, buttons, gamepad state and pointer observations.
Mouse movement and wheel impulses are delivered only on the first held frame.
To sustain a delta every tick, provide separate samples. Logical frame holds
similarly repeat actions but deliver ordered messages only once. These rules
prevent a single wheel event or UI edit from accidentally executing 60 times.

Admission bounds are 100,000 expanded frames, 16 MiB of expanded input and 64 KiB
per device sample. The operation's smaller tick/request limits still apply:
HTTP scenarios and change workers allow at most 10,000 ticks, for example. Holds
are expanded before dispatch and serialize without retaining a second repeat
instruction. Invalid ranges, unknown fields, extra frames and mixed input modes
are errors.

Every execution maps samples through the current world's input maps before the
fixed tick. That includes each independent save continuation, campaign transition,
profiling repetition and change-evaluation worker. Bindings changed by gameplay
therefore take effect at the next input boundary. Profiling reports mapping under
`outside_tick.input_mapping`. Normal input-context routing, buffering, pause and
capture-reset semantics still apply to the resulting logical actions.

The verifier independently maps each native/Wasm/restored runtime. Change capture
replays the original raw worker tape, checks every tick hash, then retains the
resolved logical tape in its derived debugger bundle. A passing headless check
proves mapping and simulation, not OS focus, pointer capture, hardware input or
GPU behavior. Keep real host acceptance for those boundaries.

`node scripts/check-device-scenarios.mjs NEW_DIRECTORY` reuses the bundled arena
fixture with keyboard, wheel and XZ-pointer bindings. It compares raw and logical
holds, runs profiling, and checks exact native/Wasm save continuation through the
public CLI. Build the current SDK CLI and Wasm first. The check creates only a
small temporary scene fixture and evidence, with no game crate or compiler cache.
