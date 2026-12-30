# Logical and device input scenarios

Use [gameplay invariants](gameplay-contracts.md) to check a condition at
each input boundary, including pauses, and reduce a failure to a replay.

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
recorded world observations, not screen coordinates; see [pointer input](../reference/pointer-input.md).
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

## Platform section

A scene-mode scenario may carry `platform` to run the shared `PlatformHost` in Mock mode
around every input frame, so days of device life (away jumps, rewarded ads, purchases, remote
config) compress into one deterministic run:

```json
"platform": {
  "policy":   { "lifecycle": [{"at": 600, "away_ms": 28800000}], "ads": {"rewarded": {"outcome": "reward"}} },
  "bindings": { },
  "channel":  "lab"
}
```

`policy` is a `MockPolicy` (at most 256 KiB; [platform services](../architecture/platform-services.md#mock-provider-scenarios-and-simulators)).
`channel` is `lab` (default) or `panel`. `bindings` is the `platform.toml` model as JSON; omitted,
it is `Bindings::default()` and `platform.toml` is never loaded. With the policy's `host.platform`
left at its default `mock`, every `ads.show` and `purchases.buy` resolves to `mock/<placement>` and
`mock.<product>` without a binding. With `ios` or `android` they resolve `rejected` unless the
scenario carries bindings that cover them.

Admission refuses (`invalid_platform_scenario`) `platform` with `playtest` (a recorded tape already
carries its platform messages), with `device_inputs` (physical frames map through the live world and
cannot be merged into `actions`), with `mode: "session"`, with a bad policy, bindings or channel, and
an authored `actions` message on `engine.platform@1`, because the mock owns that channel. A request
without `platform` keeps accepting such messages. An application that registers no
`engine.platform@1` host channel fails with `platform_unregistered`. `engine change` refuses a case
whose scenario has `platform` (`change_platform`), and profiling refuses it (`profile_platform`):
evaluate or profile the scenario's `resolved_request` instead.

**Execution.** One mock pass steps the application through the ordinary scenario step (page
admission and fault handling included). Per frame it composes the authored actions, the kernel
messages (`engine.input_capture_reset@1`), the messages the driver injects (including the away
jump's `clock.sample` and `lifecycle.resumed`, and clock samples at the policy's cadence) and then
the authored messages, in that order. A frame that fails `InputState::validate` ends the run with
`platform_lane_overflow`; a driver error ends it with `platform_host_error`. The journal is
persisted in memory after every frame, as `mock::drive` does.

**Resolved tape.** The result carries `resolved_request`: the authored request without `platform`,
whose `actions` are those composed frames (consecutive equal frames with no messages are held; the
empty tail is dropped). Assertions, `ui_observations`, `checkpoint_at` continuation and
native/Wasm parity all run on that tape, and `engine verify` replays it in Wasm. The mock pass's
final snapshot must equal the resolved run's; if not, the scenario fails with
`platform_mock_divergence` in `fault` and `platform.divergence`. A tape past the 16 MiB or 100,000
frame admission bounds fails with `platform_tape_too_large`. A mock-pass fault returns the mock
run's result (assertion rows all failed, `platform` present, no tape).

**Result.** `platform` has bounded lists, newest last, each with a `truncated` count: `requests`
(each request with its outcome and tick, from the request log, the injected `request.result` messages and the records the world still holds; 64), `effects` (at most 128), `receipts` (32), `inbox_history` (grants
admitted per tick), `dispatched` (256), plus `desired`, `ledger`, `injected_messages` and
`mock_hash`. `resolved_request_sha256` is the SHA-256 of the compact JSON of `resolved_request`
(with `hold`; the hash covers the tape's `response` field as authored). Compact output (64 KiB) carries `platform_summary` (`requests`, `grants`,
`receipts`, `divergence`) and the hash, never `platform` or `resolved_request`; rerun with full
output to fetch the tape. Verification reads `resolved_request` from the full native output and
does not recompute the hash.

**Accepted limit.** A platform scenario has no save cadence, so the commit barrier never fires:
purchases stay in `ledger.finish_queue` and are never finished, and rewards are never compacted.
`platform.ledger` shows this state. Save and kill behaviour belongs to `DeviceLife` and
`engine platform simulate`, not to scenarios. Wasm grant parity (rewarded and purchase) is not
proven by the fixture's scenario; the platform conformance fixture covers it.
