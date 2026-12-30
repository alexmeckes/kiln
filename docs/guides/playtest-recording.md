# Playtest recordings and regression cases

## Compare moves from one checkpoint

On a new `kiln new --scripted` game, run these commands from the game directory.

```sh
kiln discover --kind action
kiln why --scenario tests/smoke.scenario.json --pointer /resources/engine.script_state@1/globals/status --compact
kiln branch --scenario tests/smoke.scenario.json --at 17 --try move_right --try move_left --replay move_right --compact
```

The starter reaches its goal on input 18. `why` reports the state before that
input in `before_input`. Its `boundary` is the value for `--at`. Its `tick` is
the clock that a script reading `tick()` sees during that step. Checkpoint
starts and pauses can make these numbers differ. At boundary 17 the player
can still turn back. Moving right wins 100 points and moving left keeps the
game in progress.

Each call runs the first N inputs once and forks an independent simulation
for each candidate. The checkpoint stays in memory. Supply its
`checkpoint.state_hash` as `--expected-state-hash` on a later call to reject a
changed starting state. Repeat `--observe /pointer` to choose fields. With no
selection, Kiln uses up to eight distinct assertion paths from the source.
Check `result.passed` for execution faults and compare the fields to judge
the moves. The comparison and its verified replay leave out the original
end assertions and invariants. `ignored_invariants` counts any rules left out.
Use [explore](gameplay-contracts.md) to search for inputs that violate a rule.

Use `--try idle` to wait or `--ticks N` to hold each move. For simultaneous
actions and sequences, pass a request to `kiln branch --request -`, MCP
`kiln_branch` under `request`, or HTTP `POST /api/branch`.

```json
{
  "scenario": "tests/smoke.scenario.json",
  "at": 17,
  "candidates": [
    {"id": "right", "actions": {"move_right": 1}, "ticks": 3},
    {"id": "wait", "actions": {}, "ticks": 2, "then": [{"actions": {"move_left": 1}}]}
  ],
  "observe": ["/resources/engine.script_state@1/globals/status"],
  "replay": "right"
}
```

With `replay`, Kiln independently replays the selected route from the original
start and checks a save continuation. Save `result.replay.scenario` as a
`.scenario.json` file for `kiln scenario` or `kiln feedback`. It asserts the
observed values that fit in the report and the final state hash. Review those
assertions before adding the file to `engine.toml`. Remove the hash assertion
if future changes should preserve just the gameplay expectations.

Use a single scene and logical actions. Device and platform inputs must first
be resolved to a logical tape. Source recording hashes are checked through
the selected boundary. The old suffix and its pause controls are discarded.
A comparison accepts up to 16 candidates and 3,600 input frames each. The
prefix, alternatives and optional independent replay together may use up to
100,000 frames (10,000 over HTTP). Requests and comparison results each fit
in 64 KiB. An optional replay can add up to 1 MiB.

## From a bot loss to a regression

From the SDK root, run the following commands with a current `target/debug/kiln`.
The first writes a new file in the example project. Choose a different name
for a repeat run. Kiln never replaces a scenario or edits `engine.toml` here.

```sh
target/debug/kiln playtest --project examples/scripted-arcade \
  --policy random --runs 24 --max-ticks 600 --replay fastest-death \
  --replay-out tests/repro.scenario.json
target/debug/kiln scenario --project examples/scripted-arcade \
  --request examples/scripted-arcade/tests/repro.scenario.json
target/debug/kiln why --project examples/scripted-arcade \
  --scenario tests/repro.scenario.json --pointer /resources/engine.script_state@1/globals/hp
```

The request file for `scenario` is relative to the current directory.
`--replay-out` and `why --scenario` use project-relative paths. A Rust project
needs a current native application. Run `kiln build --project PATH --profile dev --native-only`
or use an existing paired build. Scripted projects run directly. The report
records the scene revision, manifest and asset digests, runtime, application
identities and selected build. A concurrent source edit invalidates the result.

To open the whole report in Studio, omit `--replay-out` and save the JSON
printed by `playtest`. This keeps the bot, episode label and suggested watch
pointer with the inputs. The exported scenario also opens on its own.

- Omit `--replay` for ordinary telemetry. Each outlier includes a one-run
  recipe with its seed, weights and overrides. The recipe reruns a bot.
  For a durable reproduction, record the exact resolved inputs.
- Select `first`, `fastest-win`, `fastest-death`, `highest-score`,
  `longest-stall` or `first-fault`. For `--policy compare`, also specify one
  participating policy such as `--replay-policy goal-seek`. Ties use the first
  episode in the requested seed order. No match returns `playtest_replay_unavailable`.
- Each recorded episode is limited to 3,600 inputs and 512 KiB of encoded actions.
  Recording adds state hashing to the selected policy. The winning episode must
  reproduce every boundary in a fresh simulation and pass save continuation
  before export. `result.replay` carries the episode index, input digest, final
  hash, verification result and either the inline scenario or the new file's
  path, size and SHA-256. Keep the report for its source and build details.
- Check `result.passed` for the entire batch and `result.replay.verified` for the
  selected episode. A gameplay loss is valid evidence. A runtime fault fails
  the batch and exits nonzero. Use `--replay first-fault` without an output
  path to inspect `completed_actions`, `completed_hashes` and the failed input
  when available. Kiln retries the action or final validation in a fresh game
  after matching the completed states. Check `replay.failure.reproduced` and
  `replay.failure.divergence` for the first difference. Kiln compares the
  complete error digest and limits the text in each diagnostic to 2 KiB.
  Open that report in Studio to inspect the completed inputs.
  The attempted step stays separate and the download action stays disabled.
- MCP `kiln_playtest` and its legacy alias `engine_playtest` accept e.g.
  `{"policy":"compare","runs":4,"max_ticks":240,"replay":"fastest_win","replay_policy":"goal_seek"}`.
  They return an inline recording only on explicit request and never write files.

## Inspect a recording in Studio

Start Studio from the SDK root with up-to-date web bindings. Scripted games
use the SDK bindings directly. Rust games use their selected project build.

```sh
target/debug/kiln serve --project examples/scripted-arcade --web web --port 0
```

Open the printed URL and select the saved scene (`scenes/main.scene.json`
in this example). Under **Scenario runner → Open replay**, choose a verified
playtest report containing an inline scenario, a fault report, an exact `.scenario.json`, or
`playtest.json`. **Latest recording** loads the newest retained browser report.
Studio replays the resolved inputs in a separate Wasm simulation. It checks the
initial state, applies pause events in order and stops at the first mismatched
hash. A file with a failed input can still show its completed prefix.

When you scrub back, Studio can resume from a checkpoint it made while
verifying the recording. It checks the restored hash and each subsequent
input. If a checkpoint fails to restore or its replay differs, Studio retries
from the original start before reporting a difference. The index holds up to
48 checkpoints within a 4 MiB budget. It stays in memory and expires after
one minute of inactivity. It never writes to a player's save slot.

1. Scrub to an input boundary. Boundary 0 is the starting state. A checkpoint
   can start at a later tick and consecutive paused inputs can share a tick.
   **Preview frame** installs a frozen, verified frame after you stop live play.
   The authored scene stays unchanged.
2. A report opens on the selected win, loss or high score pointer when available.
   Edit **Watch** to inspect any other JSON pointer. **Explain writer** uses the
   local project service to check the same prefix and trace the last change.
   If the change happened earlier, use **Go to input** to inspect it. In the
   CLI, `why --tick N` selects input boundary N. Compare `requested_tick` and
   `changed_at_tick` with the corresponding boundary fields. For a platform
   mock, CLI `why` resolves the platform responses through the scenario driver.
   World sessions return `why_session_unsupported`. Replay them with `scenario`.
3. Return to the end of a matching recording. Expand **Review regression**,
   choose a comparison and supply the intended final JSON value. **Download
   scenario** preserves the seed, inputs, checkpoint if present and pauses.
   The new assertion replaces the reproduction hashes. Run the downloaded
   case and review its result before adding the file to the manifest's `tests`.

For example, watch `/resources/engine.script_state@1/globals/hp` in Prism Dash.
If the intended behavior is to survive the encounter, select **At least** and enter
`1`. Confirm the case fails on the original loss and passes after the fix.
To preserve a particular loss as expected behavior, choose **Equals** and enter `0`.
Keep the exact recording alongside the reviewed case for diagnosis.

The Studio inspector accepts single scenes with 32-bit seeds and fully expanded
logical frames. Use the CLI for physical input tapes, platform mocks or larger
seeds. A hash match establishes state agreement for the inspected prefix.
Run `kiln scenario` to evaluate assertions and save continuation.

## Record a player session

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

With a current CLI, matching bundled `web/pkg`, pinned npm dependencies and Chromium,
run the host checks, the Studio browser workflow and the native scenario cases.

```sh
node scripts/host/check-studio-replay.mjs
node scripts/browser/check-studio-replay.mjs
cargo test -p engine_cli --test it --locked -- playtest_scenarios::
```

The browser check uses a private copy of Prism Dash. It exercises a real
Wasm recording, local retention, reviewed download, offline promotion, native
writer lookup, a deliberate hash mismatch and frozen preview. After a paired
build of Sky Citadel, `node scripts/verify/check-playtest-replay.mjs` checks
the custom gameplay resource, compares serial and parallel selection, verifies
the Wasm boundaries and restores a native save in Wasm.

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
