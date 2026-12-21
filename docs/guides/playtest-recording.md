# Playtest recordings and regression cases

Use **Playtest recording** in Studio or the exported browser player. **Start
recording** begins from the current single-scene checkpoint. **Restart & record**
starts from the admitted fresh game, before its first input frame; use this when
the eventual regression must survive gameplay or authored-content changes.
Recording is explicit and off by default. It does not enable telemetry or upload
anything.

Play normally, enter a note, and select **Report this moment**. The next submitted
frame produces two downloads:

- `playtest.json`: original scene and checkpoint, initial/final authoritative
  snapshots, resolved logical actions and ordered widget/input messages, boundary
  pause controls, per-boundary state hashes, sampled tick CPU timings, note and a
  bounded canvas image with camera/viewport metadata.
- `playtest-exact.scenario.json`: an ordinary scenario request that restores the
  original checkpoint, checks every recorded boundary, and verifies serialized
  save continuation. The exported player's manifest supplies `source_scene`;
  offline Studio uses `scene.json`. Adjust only the project-relative path if the
  original scene lives elsewhere; do not replace checkpoint or content identities.

A stopped/faulted recording can still report its last valid prefix. If a recorded
step throws, its attempted input is retained separately, and reporting also
produces `playtest-failure.scenario.json` to rerun that attempt. A promoted
regression includes the failed input; the promotion helper first confirms it
still fails in the original runtime after verifying the complete retained prefix.
When error text was retained, the replay must reproduce its recorded text.
An unexpected success or different failure leaves the requested output unwritten.
Exact hash replay covers the valid prefix,
never a partly written failed frame. Its reason
is explicit, and no screenshot is claimed for a stopped capture. A replacement
runtime or an unrecorded state mutation stops the tape rather than combining
incompatible histories. Reporting does not step, restore or modify gameplay.

Exact replay reads the same authoritative digest at each input boundary via
`WasmSimulation.state_hash()`. The helper also works with older game builds
that expose the digest through `state_json()`. Initial and final snapshots and
save-continuation comparisons still cover complete state.

## Reproduce and establish the expectation

Use the original project and compatible compiled application:

```sh
engine scenario --project /absolute/game --request playtest-exact.scenario.json
```

Check `result.passed`, not just the transport's `ok`. Exact replay failures report
`fault.code: playtest_divergence`, `input_boundary`, simulation `tick`, and the
expected/actual hashes. The final snapshot remains available for inspection.
During `engine verify`, the compact finding carries the same `playtest_divergence`
code, `input_boundary`, `tick`, `expected` and `actual` hashes in
`findings[].details.causes[]`. Its `runtime` field identifies the native or Wasm
replay that detected the first differing boundary.
Pause-only boundaries need not advance the simulation tick. Corrupt, changed-scene
or incompatible-catalog checkpoints fail normal runtime admission; they are never
repinned or silently restarted. The normal debugger remains useful for isolated
stepping, queries and traces; recordings reuse scenario execution and do not
create debugger sessions or infer a causal system from a hash mismatch.

Write explicit desired assertions, for example `expected.json`:

```json
[{"path":"/resources/my_game.state@1/door_open","op":"eq","value":true}]
```

For a recording downloaded from a packaged player or project Studio, pass the
project that retains its original build:

```sh
node /absolute/engine/scripts/playtest-regression.mjs \
  --project /absolute/game --recording playtest.json \
  --assertions expected.json --start fresh --output door.scenario.json
```

The helper uses the recorded scene path and exact publication ID, verifies the
retained package, and replays a private copy of its bindings. It works when a
newer project build is selected. The result includes `recorded_build_id`.
Use `--path` to set the emitted scenario's project-relative scene path explicitly.
For an offline or bundled recording, or when you retained compatible bindings
separately, pass `--pkg /absolute/path/to/pkg` in place of `--project`.
A bundled SDK fixture can use `--pkg /absolute/engine/web/pkg`.

In `--start fresh` mode the helper first compares the recorded initial snapshot
with fresh startup of the original scene and seed. A mid-session recording
produces a compact diagnostic with the first differing JSON pointer. This check
also detects tick-zero state that was edited or paused after startup.
After admitting the start mode, the helper restores the original checkpoint and
verifies every recorded boundary and the complete final snapshot. The fresh
case omits the old checkpoint/hashes and executes current source from startup, so
an intended gameplay change can pass without carrying old simulation authority.
Startup runs trusted game callbacks; this helper is not a sandbox.

`--start checkpoint` retains the original checkpoint but replaces observed hashes
with your assertions. This supports bounded mid-session checks within compatible
simulation/content identities. It does not make incompatible code or scene edits
loadable. Neither mode guesses correct behavior from the observed buggy result.
The output path must be new; the helper never overwrites a case.

Run the case before changing anything and confirm it fails for the intended
reason. Make the guarded repair, rerun it, and compare the assertion's actual
value and final snapshot. Add the case path to your manifest's existing
`tests = [...]` list to include it in `engine test` and `engine verify`.
Verification uses the same checkpoint/startup and pause rules in native and Wasm,
including native saves restored in Wasm and exact continuation. Focused scenario
success does not replace full target/device acceptance.

## Bounds and coverage

- At most 3,600 input frames, 256 ordered pause controls and 8 MiB per capture.
  The recorder counts encoded UTF-8 bytes and replaces the previous final
  snapshot when admitting a boundary. If a step or pause would exceed the cap,
  gameplay continues and the tape keeps the previous valid boundary. A report
  that cannot fit its screenshot records the omission and keeps the note when
  space permits. Limits retain a reproducible prefix;
  this first recorder is not an always-on rolling history. Timings exclude the
  recorder's snapshot/hash work and are observations, not a performance budget.
- IndexedDB retains at most three recent unpinned captures (24 MiB total). Opening
  the panel or storing/reading a capture prunes records older than seven days.
  New records carry their storage time in the key. Cleanup and writes can prune
  those keys without loading prior recordings, and **Download latest report**
  reads only the newest bundle. Stores containing older UUID keys retain their
  original ordering and expiry through the compatible full-read path.
  Exported files are user-owned and are not deleted automatically. Immutable game
  assets remain hash references; no build caches or asset copies are retained.
- This version supports single scenes and records resolved engine input, not raw
  keyboard/pointer events. Replaying tests gameplay responses; it does not retest
  changed input bindings, OS focus, IME or device hit testing. Real browser input
  checks remain separate. World travel, streaming/admission events, network
  authority and arbitrary live edits are outside the tape contract.
- Images capture the rendered canvas, including sampled presentation, not DOM UI
  or audio. A hash match establishes simulation state, not visual equivalence.
  Capture imports retain normal runtime validation and size limits; hashes are
  consistency checks, not signatures or trusted provenance.
- `engine profile` rejects playtest extensions explicitly. Use ordinary scenarios
  for isolated performance measurements; enabled recording adds serialization
  overhead. Player saves and existing verifier acceptance semantics are unchanged.

## Repeatable proof

With a current CLI, matching bundled `web/pkg`, pinned npm dependencies and Chromium:

```sh
node scripts/check-playtest-host.mjs
node scripts/check-playtest-workflow.mjs test-results/playtest-new
cargo test -p engine_cli --test it --locked -- playtest_scenarios::
```

The workflow adds an input map and intentionally reduces speed on a disposable
copy of the existing Arena fixture through guarded operations. It records real
browser keyboard input on WebGPU/WebGL, captures Studio input, replays in native,
checks retention/expiry, exports an explicit failing fresh-start regression,
repairs speed through a guarded edit, and compares native/Wasm and serialized save
continuation. The obsolete exact checkpoint must reject the repaired scene.
Reports, before/after snapshots, exports and images stay in the requested fresh
output directory; no independent game, Cargo cache or SDK copy is created.

[Recorded acceptance](../evidence/playtest-acceptance.json) links the original reports and
source/artifact hashes. The measured repair-to-verification time is a local warm
fixture observation, not a general speedup claim. Native WebView acceptance covers
packaging/render/save/relaunch; recorder downloads are tested in Chromium.

## Workshop missed-delivery trial

To reproduce a player report in Chromium using a warm development build,
run `target/debug/engine dev --project "$PROJECT" --port 4182` from the SDK
checkout. Set `PROJECT` to the game you are investigating, open the reported
URL, and press **Play**. The `dev` command prints the URL. The `--no-open`
flag belongs to the separate standalone `play` command.

In a disposable Workshop copy, the gate advanced using the number of shots
fired. All 12 existing scenarios, their native/Wasm save checks and the game's
Rust tests passed. A fresh Sol agent got the player's report that the gate
skipped a lane after a miss. It reproduced the miss and the subsequent delivery
with Playwright keyboard input in Chromium's WebGL Studio Play session.

| Milestone | Elapsed from the agent's first clock reading |
| --- | ---: |
| Observed the wrong gate position in Chromium | 53 s |
| New scenario failed on the original fault | 69 s |
| Edited the gameplay rule | 86 s |
| Verified all 13 cases on native and Wasm | 119 s |

The agent expressed the short input sequence directly as five device samples in
the [declared regression](../../examples/workshop-game/tests/missed-delivery.scenario.json).
The gate stayed at 0 after the miss at tick 89. The tick-100 checkpoint retained
one shot, one miss and zero score. With 140 further frames, the broken run and
its restored copy agreed on the same wrong result: score 1, gate at +2. The
assertion for the intended lane, −2, caught it. The repaired run passed on
both runtimes and a second Chromium run confirmed the visible behavior.

Browser reproduction was the longest measured step. It included launching the
local service, obtaining host permissions and driving the keys. The agent also
retried one unsupported CLI flag. The clock covered one warm-cache trial and
excluded the coordinator's initial build and the final browser confirmation.
