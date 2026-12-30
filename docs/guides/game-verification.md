# Verify a game from source to its target player

Run the supported command after finishing source edits:

```sh
cargo build -p engine_cli --locked
./target/debug/engine verify \
  --project /absolute/my-game \
  --output /absolute/my-game/.engine/evidence/acceptance-01
```

Requires Python 3.9+, Node 22+, the pinned Rust/Wasm/bindgen tools, and this SDK's
`npm ci` dependencies. The command resolves the verifier from the project’s declared SDK. For full web checks, install Chromium with `npx playwright install chromium` if
neither Playwright Chromium nor local Google Chrome is available. `--python` and `--node` select interpreter executables. The underlying
`python3 scripts/verify-game.py` entry point remains supported, with `--engine`
for selecting its CLI. `engine verify` returns the usual JSON envelope and exits
nonzero for any failed stage. `--mode full` is the default.

For the development loop, use an explicit iteration run:

```sh
./target/debug/engine verify --project /absolute/my-game --mode iteration \
  --output /absolute/my-game/.engine/evidence/iteration-01
```

| Check | `iteration` | `full` (default) |
| --- | --- | --- |
| Early native scenario and save checks | Required first | Required first |
| Matching development native/Wasm build | Required | Required |
| Target-aware doctor diagnostics | Required | Required |
| [Native visual checkpoints](visual-verification.md) | Required with `checks/visual.json` | Required with `checks/visual.json` |
| Rust tests and declared scenarios | Required | Required |
| Authored UI at configured viewports | Required | Required |
| Exact native/Wasm parity and JSON save continuation | Required | Required |
| Requested live scenario UI observations, including save restoration | Required when declared | Required when declared |
| Final authored-source and selected-build freshness | Required | Required |
| Release export | Skipped | Required |
| Web: device UI, rendering and project browser hook | Skipped | Required |
| macOS / Windows native: integrity, GPU frames (Metal / DX12) and save/relaunch/resume | Skipped | Required |

Iteration requires Python, Node and the Rust/Wasm/bindgen tools, but does not launch
a browser or require Chromium. It validates the same authored configuration and
hook path, while leaving the hook unexecuted. A stale retained release does not
block iteration. Run full verification before accepting an exported game.

Both the compact command result and `report.json` include `mode`, `coverage`,
`browser_backend` and `full_acceptance`. Coverage entries are `passed`, `failed`, `skipped`
or `not_completed`; logs explain an incomplete stage. `passed:true` means the
requested mode passed. **`full_acceptance:true` requires a successful full run
with `--backend both`, or full native desktop verification (macOS Metal / Windows DX12)**. Iteration and explicitly narrowed browser runs always
report `full_acceptance:false`. This remains bounded acceptance of the declared
checks, not proof of game completeness.

The output directory must be new, outside the project or beneath its
`.engine/evidence/`. Successful full runs leave a standalone package in `OUTPUT/player`,
web screenshots/reports in `OUTPUT/browser` or native reports/saves in
`OUTPUT/native`, and a compact `report.json`
linking every stage's full JSON response and stderr log. Stdout is one compact
JSON result; progress goes to stderr. Iteration retains the same development
evidence and report without a player package or browser directory. Nonzero exit
means the requested workflow did not pass.

For failed child checks, start with the compact `findings`: they include the
underlying report error, `details.stage_report`, stdout/stderr paths and exit
code. Browser errors can live only in `browser/report.json`, with empty stderr.
The coordinator reads at most 256 KiB of that report, retains at most 2,000
characters per cause, and marks truncation explicitly. Missing, malformed or
oversized reports fall back to a bounded stderr tail; the original failure stays
failed. An attempted failing browser/UI/parity check is `failed`, while later
checks remain `not_completed`.

Exact state, save-continuation and live-UI comparison failures also expose
`code: "exact_snapshot_mismatch"` in `findings[].details.causes`. The cause includes
the scenario, comparison label, stage, JSON Pointer `path`, and `expected`/`actual`
previews. `exists:false` means a missing member, distinct from a present JSON
`null`. The root pointer is `""`; `"/"` addresses an empty property name. Numeric
comparisons remain exact, with JSON-equivalent signed zero treated as equal.

Scalar previews retain numbers, booleans and null; strings stop at 256 characters.
Containers report their type and size instead of copying the subtree. Paths and
scenario names stop at 1,024 characters, comparison labels at 128; each shortened
field is marked with its corresponding `_truncated` flag. Value previews have a
`truncated` flag. The simulation report retains the same `diagnostic` at the top
level and on the failed case, alongside complete `*-expected.json` and
`*-actual.json` snapshots. This identifies a mismatch at a checked boundary,
not necessarily the first frame where the runtimes diverged. It does not rerun
gameplay, weaken equality or replace the full evidence.

When a project installs `checks/visual.json`, include at least one named
checkpoint and enable native capture in the selected application. The
verification command runs these cases after the development build and
repeats them on resume. Inspect `visual.json` and the digest-named images in
`visual/` under the output directory. To restore the frames for Studio, copy
the reviewed files to `checks/visual/` in the matching project. Verification
retains the evidence on a rule failure and stops before export. This stage
covers the native offscreen renderer. Target-specific tests still apply.

The early native gameplay gate exposes up to eight structured causes from its
failed batch through the same `findings[].details.causes` field. An endpoint
assertion failure has `code: "scenario_assertion_failed"`, the scenario source,
zero-based `assertion_index`, JSON Pointer `path`, `op`, and bounded
`expected`/`actual` previews. Big-number comparisons preserve `numeric: "big"`
and the original string values. For `exists`, the expected boolean is the
assertion operand; `actual.exists` reports whether the member was present.

`scenario_runtime_fault`, `scenario_execution_failed` and
`scenario_continuation_failed` distinguish a faulted runtime, failed worker and
failed or missing requested save evidence. A fault suppresses the original run's
assertion diagnostics because the engine marks every assertion failed when it
faults. Unsupported failure shapes retain `scenario_result_failed` and the batch
evidence link. The native report keeps `diagnostics` and
`diagnostics_truncated`; compact findings preserve the limit as
`details.causes_truncated`. Complete results remain in `batch-N.json`. Failed
feedback never creates a reusable evidence receipt or proceeds to the paired build.

Live UI assertion failures use `scenario_ui_assertion_failed` with the same
assertion fields plus `run` (`original` or `restored`), `observation_index`,
`input_boundary`, simulation `tick`, and `viewport`. Their pointers address the
layout report, not the simulation snapshot. Observation indices retain authored
order; paused input boundaries can share a tick. Already observed UI failures
remain visible after a later runtime fault because they were evaluated when the
layout was sampled.

`scenario_ui_observation_missing` reports `run` and `missing_count` without
inventing a boundary or value for unobserved layouts.
`scenario_ui_continuation_mismatch` identifies the engine's failed complete-row
comparison after restoration. UI causes share the eight-cause limit with other native failures. These
diagnostics read existing evidence, never rerun layout, reinterpret assertions,
or establish pixel/device rendering correctness.

Save and complete-UI restoration failures include a bounded `difference`:

- `comparison: "snapshot"` compares the recorded original final snapshot with
  `continuation.restored_snapshot`. Its `path` addresses that snapshot.
- `comparison: "ui_observations"` compares original observations at or after
  `checkpoint_at` with `continuation.restored_ui_observations`, preserving authored
  order. Its `path` addresses the filtered observation array: for example,
  `/0/layout/elements/ID/text/plain_text`. Earlier observations are excluded using
  input boundaries, never simulation ticks.

`status: "different"` includes the JSON pointer and bounded expected/actual
previews. `no_difference` only means those recorded values matched; the engine's
failed verdict remains failed (for example, an assertion or missing observation
can fail without changing the final snapshot). Missing evidence or faulted runs
produce `unavailable`. `limit_reached` identifies a node, depth or key-work limit;
it never means the remainder matched. Comparisons visit at most 10,000 values,
descend 64 levels and inspect at most 1,048,576 key characters, with bounded key
sorting. They stop at the first differing field in deterministic key/array order,
not the first divergent gameplay frame. Causes beyond the shared eight-cause
limit do not trigger comparison work. Full batch evidence remains authoritative.

An error such as `listen EPERM` can indicate execution-environment permissions,
not a broken game. Inspect the cause, obtain the normal authorized execution
access if needed, and rerun into fresh evidence. Verification does not elevate
permissions or retry automatically. Preserve the failed report separately.

After fixing a native gameplay failure, read the finding's
`remediation.reruns`. Each entry identifies a declared scenario and gives
`command` as an argument array for `engine feedback`. Pass that array directly
to a subprocess. It uses the current project sources and the verifier's native
worker timeout. Several assertion failures in one case produce one command.
Only complete scenario paths that still resolve to their declared project file
qualify. Check the exit status and `result.passed`, then run `engine verify` for
the target to check the full suite.

For a measured example, see the Workshop gameplay repair trial.

Progress identifies each stage, elapsed seconds and its retained stderr log.
While a command runs, the coordinator emits a heartbeat every 15 seconds. Build
children report lock waiting, dependency resolution, source observation, artifact
verification, native/Wasm Cargo, staging and scenario phases, with five-second
phase heartbeats. A heartbeat means the phase is still open, not a percentage or
proof that the compiler is making progress. `ended`/`finished` records describe
process lifetime; only the final result establishes success.

The report retains the development rebuild plan, actual artifact actions,
compilation/staging timings and Cargo's fresh/compiled artifact counts. Rust test
and scenario timings are separate. A `compiled` build action means Cargo ran;
zero compiled artifacts means Cargo reused its outputs. Tests execute on
every fresh verification; explicit resume can reuse a matching accepted result.
An unchanged verified bundle skips the paired build's native/Wasm Cargo work;
the early gate uses the native feedback route and reports its own compilation counts.
Warm reuse clears the old publication's Cargo capture metadata so earlier compiler
work cannot be mistaken for work done in the current attempt.

For iteration measurements, run into a fresh evidence directory after each edit
and compare the same stage names in `report.json`. Measure unchanged, scene-only,
CLI-authoring-only and gameplay-source edits separately. Compare build plans and
artifact counts alongside wall time; machine load, cache temperature and profile
changes can dominate a single sample. Compare runs using the same mode. Scene
edits still run validation, scenarios and parity even when compiled artifacts are
reused; full mode also runs export and browser checks.

Individual scenario calls support [compact selected feedback](scenario-feedback.md).
The parity stage always requests full snapshots and saves, regardless
of the response preference in a declared scenario.

## Native gameplay first

Both iteration and full verification run the declared scenarios through the
existing CPU-only native feedback API **before** requesting a paired build.
An assertion, startup or save-continuation failure stops the run at
`native-feedback`; Wasm compilation, UI checks and export have not started.
The report exposes `first_gameplay_result_seconds` and `native_feedback_report`.
This measures the completed native gate, including preparation and compilation,
not first frame latency. It is not full acceptance.
While the batch runs, stderr emits a JSON progress event for each completed
native scenario (`stage: "native-feedback"`, `child.phase: "native_scenario"`).
`child.scenario` names the declared case. For a failure, `child.cause` gives
the first available diagnostic, including the assertion path and expected and
actual value previews when available. `child.rerun` is an argument array for
replaying that case. Oversized details are marked `details_truncated`; the final
report retains the full diagnostic route. These notices are provisional until
the batch exits and the verifier rechecks its source guards.

The summary records `first_native_case_seconds` and `first_native_failure_seconds`
from invocation to the first forwarded notice of each kind. A missing notice
leaves that clock null, including when resuming an already accepted native stage.
An ordinary gameplay failure lets the rest of the native suite finish. A passing
gate continues through the usual Wasm and save checks. Editing guarded sources during verification
invalidates that run. Verify the repaired sources in a fresh run.

On a busy Mac, a warm Workshop run reported a deliberately broken launch
assertion at 2.72s and completed its 12-case native gate at 13.14s. The live
notice and final finding both reported `/tick`, expected `-1`, actual `120`,
and the same focused rerun command. With all cases passing, two runs of the
previous native gate took 12.66s and 12.25s. Two runs with notices enabled
took 12.22s and 12.17s on the same warm worker build, with the comparison
order reversed for the second pair.

The gate report keeps bounded case summaries; each case links to its complete
batch evidence, including assertions and save-continuation witnesses. This keeps
large saves from hiding the failed scenario in the command's compact diagnostics.

The gate pins the discovered scenario bytes, preserves assertions, input and
checkpoint boundaries, and retains full output for reuse. The verifier gate chunks suites into batches of at most 50 cases and 72,000 ticks
(while direct local `engine feedback --batch` accepts up to 500 cases and 1,000,000 ticks),
and each declared scenario at most 100,000 ticks. Each batch's worker deadline is 25 ms per tick, at least
120 seconds, and at most the smaller of `--timeout` and the worker's 30-minute ceiling. The whole native gate
still runs within one `--timeout`, so a suite whose batches need longer than the default 1,800 seconds needs
a larger `--timeout`. A focused rerun command uses the same rule with its scenario's own ticks. A batch
of two or more cases whose output exceeds the worker's 128 MiB output bound is retried as two halves
without repeating any scenario's live notice, and each batch summary in the gate report names the planned
batch it came from.
Each case gets a fresh runtime. Complete verification still runs Rust tests,
declared scenarios and exact Wasm/save comparisons. The paired dev build
uses the same private Cargo cache as native feedback; it should not recompile
unchanged native artifacts.

### Reuse native scenario evidence

Within a run, the native gate writes a digest-pinned index of its exact requests
and full batch results. The test and parity stages share one reader that checks
the original suite revisions, complete authored-file inventory, source identity,
executable bytes and request. New authored files also invalidate the evidence.
Only an exact match can replace native execution. Wasm still runs and compares
complete state, live UI observations and save continuation.

During a game edit, run a single Rust integration target with
`engine test --project GAME --rust-target NAME`. For example, use `audio` for
Signal Run's `game/tests/audio.rs`. HTTP `POST /api/test` and MCP `engine_test`
accept `{"rust_target":"audio"}`. Cargo uses the selected build's profile,
runtime features and project cache. A passing target returns `scope:"rust_target"`,
`rust_target:"audio"`, `rust_tests:"partial"` and `scenario_tests:"not_run"`.
The full verifier requires the complete Rust test scope.

Rust tests run independently through `engine test --rust-only --project GAME`.
That command explicitly reports `scope: "rust_tests"` and
`scenario_tests: "not_run"`; the ordinary `engine test` still runs both Rust
tests and the declared scenario suite. The verifier combines Rust-test evidence
with the accepted native scenarios and retains both reports. Before Rust tests
start, the coordinator checks each native result and its saved continuation.
It holds only the matching request, provenance and passing verdict in memory.
The parity stage reads the pinned full snapshots and saves for replay.

On a cold build the early feedback worker can differ from the published native
executable. The declared-test stage then runs the published binary and pins its
complete request and result files in the test report. Parity can reuse each
exact match from this stage. The case’s `native_evidence.stage` is `test` and
its `file` and `sha256` identify the result under `test/`. The verifier checks
the selected build ID, executable digest, source inventory, manifest, suite and
request before consuming the result. Wasm still executes every case and checks
save continuation and UI. Missing or corrupted admitted attachments fail the run.

For native scenario and world commands, the verifier requests single-line JSON
with `ENGINE_CLI_COMPACT=1`. It retains the full output and hashes the bytes
the executable emitted. On Workshop, the 16 native scenario results written
across the declared-test and parity stages occupied 10.76 MB, down from 24.65 MB.

A parity request that adds a checkpoint to a scenario without one runs natively
again: it is a different request. An incompatible native binary also requires
execution. Missing or modified indexed files, changed suite revisions and bad
digests are failures, not permission to accept incomplete evidence. Standalone
test/parity helpers without an evidence index execute their native scenarios.
`report.json` exposes `native_scenario_work` counts for reuse and execution in
both stages. Resuming preserves and rechecks the original index and attachments.

For an example of choosing a save boundary, see [Signal Run](../../examples/action-game/README.md).
Its scenario recorders write the midpoint into each tape. On a warm local run,
that let the verifier reuse the six native results for parity. The first case
arrived at 2.99s (previously 2.60s) and the full native gate finished at 85.6s
(previously 53.6s), because it also checked save continuation. The complete
iteration took 361s, down from 401s. Both runs compared the same six final
snapshots and checked both runtimes' saves at identical ticks.

In the 12-case Workshop fixture, the former three native passes execute 36 cases.
Reuse reduces that to 15: the 12-case early gate plus three parity cases that add
an undeclared checkpoint. Rust tests and all 12 Wasm/save comparisons still run.
This is an execution-count measurement; busy-host wall times are not a portable
speed guarantee.

Reproduce the ordering, early-failure and native-compilation-reuse checks on an
idle, explicitly owned existing fixture:

```sh
python3 scripts/check-native-first-workflow.py \
  --project /tmp/owned-workshop --owned-project --output /tmp/native-first-proof
```

The helper temporarily adds a failing assertion, restores the original bytes,
runs full iteration and resume checks, and cleans its owned compiler cache.
Reports retain timings and compilation counts; busy-host elapsed times are not
portable performance guarantees.

## Reading one live component

When a probe waits for a landing or a music cue, use the fixed-step simulation
directly. For example, with a current `WasmSimulation` and a known player UUID:

```js
const raw = simulation.component_json(playerId, 'engine.character_motor@1');
if (raw === undefined) throw new Error('Player has no character motor');
const grounded = JSON.parse(raw).grounded;
```

Rust exposes `engine.world().component_json(id, name)?` as `Option<Value>`.
Both paths use the scene's checked component encoder. An absent registered
component returns `None` or `undefined`. A present JSON null returns
`Some(Value::Null)` or the string `"null"`. Unknown entity IDs, unregistered
component names and codec failures return errors or throw. Each call resolves
the ID in the current scene. A prepared destination has its own view before
activation. A reused UUID can describe a different entity after a transition.

The read excludes unrelated components, physics resources, presentation and
state hashing. It cannot establish whole-world validity or replay equivalence.
Keep complete snapshot and checkpoint comparisons at assertion and save
boundaries. [Signal Run](../../examples/action-game/README.md) uses this pattern
for animation, navigation and audio. Its checks fall back to full snapshots
when older bindings lack `component_json`.

## Reading one live resource

Use a resource for state that belongs to a scene or session. For example,
Engine Lab's courier reads the course before choosing the next input.

```js
const course = JSON.parse(simulation.resource_json('lab.course_state@1'));
const progress = { collected: course.collected.length, won: course.won };
```

In Rust, `engine.world().checked_resource_json(name)?` returns a JSON value.
In Wasm, `simulation.resource_json(name)` returns JSON text. Both apply the
same wire number and decode checks as a complete snapshot to that resource
only. Unknown names, failed codecs and unrepresentable values are errors.
A registered resource containing null returns JSON null. Rust's existing
`world.resource_json(name)` remains an unchecked local serialization.

The owner reads its active world. A prepared destination reads its own
resources. Read again after stepping, loading or activating a scene. A
single read runs no semantic validators, computes no digest and makes no
claim about the rest of the world. The [audio probe](../reference/audio.md) checks
each polled value against a complete snapshot at its save points.

## Diagnosing a failed game probe

The [audio and sprite probes](../../scripts/dev/example-game-probe.mjs) use the
selected native worker and load Wasm from the same verified publication.
They require a current build. Use a new output directory for each run.

```sh
node scripts/check-content2d-games.mjs --game tactics --output test-results/tactics-sprites --gzip-snapshots
```

Read `report.json` first. Check `ok`, then `diagnostic` when present.

- A runtime fault takes precedence over goals marked failed by that fault.
- For `scenario_assertion_failed`, inspect `path`, `op`, `expected` and
  `actual`. The full reply at `diagnostic.evidence` survives a nonzero exit.
- For `exact_snapshot_mismatch`, the JSON pointer identifies the first
  difference. The report bounds long values. Replay the corresponding
  `*.request.json` to inspect the full native response.

`tape.json` records inputs through the attempted tick. The optional flag
compresses full observations. Requests, input tapes and reports stay readable
as plain JSON. The report's `live_snapshot_reads` counts full reads on the
live Wasm run only. Each save check separately replays the original inputs
from startup and compares the restored simulation with that uninterrupted
reference, including complete state and checkpoint bytes on every step.

## Batched Wasm replay

The parity stage groups identical logical scene inputs into calls of at most
3,600 input frames. It stops before checkpoints, declared UI observations and
playtest pause changes. Message-bearing frames remain individual calls, so
held input never duplicates a message. Device-input scenarios, world sessions
and playtests with per-frame hashes remain single-frame: input mapping,
transition admission and hash observations must consult each live runtime.
Checkpoint-started playtests also retain single-frame admission because their
initial tick can be near the engine tick limit, including while paused.

This reduces JS/Wasm calls without skipping simulation ticks or presentation
updates. Both restored runtimes still receive every remaining input frame;
complete native/Wasm state, serialized saves and repeated read-only UI queries
use the same comparisons. `replay_work` records calls, input-frame coverage
(including restored runtimes), bytes sent, preparation time and inclusive Wasm
step time. Step time includes simulation and presentation; it does not isolate
boundary overhead. Other replay time includes construction, saves and assertions.

For diagnosis, `scripts/verify-simulation.mjs` accepts
`--replay-mode single|batched` (default `batched`). Compare both modes using a
current retained paired build and suite on an idle, explicitly owned fixture:

```sh
node scripts/check-replay-batches.mjs
python3 scripts/check-replay-batching.py \
  --project /tmp/owned-workshop --owned-project \
  --build /tmp/accepted/build.json --suite /tmp/accepted/suite.json \
  --native-evidence /tmp/accepted/native-feedback/evidence.json \
  --output /tmp/replay-comparison --pairs 3
```

The comparison alternates run order, requires identical complete saves and
semantic results across all cases, and requires fewer calls with equal input
coverage. Timing is informational on a busy host. It compiles nothing, reuses
only guarded native evidence and cleans the owned fixture's disposable build
cache in `finally`. Never point it at an actively developed game.

The 12-case Workshop comparison reduced calls from 6,931 to 4,911 while
preserving all 6,931 input frames across the original and restored runtimes.
The four logical-input cases used 50 calls instead of 2,070; eight device-input
cases retained per-frame mapping. Complete saves, UI observations and final
states matched. Alternating busy-host runs did not establish a consistent
elapsed-time speedup: inclusive runtime stepping dominated. Treat this as a
reduction in boundary work, not a measured end-to-end latency improvement.

## Resume interrupted verification

```sh
engine verify --project GAME --mode iteration --output /tmp/check-1
engine verify --project GAME --mode iteration \
  --resume /tmp/check-1/report.json --output /tmp/check-2
```

Each attempt uses a **new** output directory. Keep the original report and its
adjacent `.verify-session.json` and stage evidence. The runner writes these
records atomically at stage boundaries and records a stage as reusable only after
its semantic checks pass. A successful process exit alone is insufficient.

Resume rechecks the original authored-file inventory, current SDK/project source
identity, selected native/Wasm publication bytes, verifier sources, selected
executables, environment (excluding shell bookkeeping) and target/mode/UI policy. Changed inputs,
missing/corrupt evidence, or a possibly live previous child reject resume before
reusing that evidence. Start a fresh verification after changing source; resume
never replaces original guards with newer observations to claim an old result.

When `resume_rejected` reports changed verification tools, read
`findings[].details.tool_changes`. `environment_changed` compares the process
environment fingerprint. `changed_file_count` includes added, modified and
removed guarded tools. `removed_file_count` counts removed paths, and
`current_files` lists up to eight added or modified tool basenames. Environment
variable names and values stay private. Restore the original inputs to resume
or start a fresh verification with the new inputs.

Matching completed `native-feedback`, `build`, `test`, `ui` and `simulation` stages can be reused.
Native feedback is reusable only after a paired build has also been accepted;
otherwise it reruns using the retained native compiler cache.
An incomplete stage runs again, along with its downstream stages. Discovery,
diagnostics and freshness checks always run. Full mode performs export and device
checks again. Reports expose `reused_stages` and each reused row's original
location; reused test timings are labeled as historical. Reuse is local evidence
integrity checking for trusted projects, not an authenticated remote attestation.

### Bounded cache retention for disposable fixtures

Normal verification never deletes a game's development cache. Explicit fixture
owners can opt into cleanup:

```sh
engine verify --project /tmp/my-fixture --mode iteration \
  --owned-fixture --cache-retention-hours 2 --output /tmp/fixture-check-1
```

Once fixture ownership is admitted, artifact cleanup runs after child processes and
verification locks are released, on success, failure, timeout and interruption.
A valid failure lease preserves the warm cache while cleanup still checks the
remaining artifacts. Reports include cleanup failures without replacing the original
gameplay failure. Rejected ownership never authorizes cleanup.

`--owned-fixture` refuses SDK/Git checkouts. It cleans that project's generated
compiler cache on success, preserving publications, reports, authored files and
saves. Its teardown uses the POSIX offline cleaner and requires `flock` and `lsof`;
normal verification and evidence reuse do not require that cleanup mode.
Failure retains the cache under a lease for 0.1–24 hours (default one hour),
measured from the original attempt; resume does not extend the deadline. Use the
same options when resuming. An expired lease rejects resume and makes the cache
eligible for the ordinary explicit offline cleaner:

```sh
python3 scripts/clean-build-artifacts.py --project /tmp/my-fixture
python3 scripts/clean-build-artifacts.py --project /tmp/my-fixture --apply
```

A fresh owned-fixture attempt after an edit can use the retained compiler cache,
but inherits its original deadline and cannot extend it. Stage evidence still
requires matching original guards and is never adopted by a fresh run.

Expiry does not launch a background deletion process. Verification and maintenance
share a lock; a live verifier prevents cleanup. Unexpired leases protect compiler
caches even if a disposable proof's `finally` block invokes the cleaner.

Fixture helpers can use `verify_resume.copy_authored_fixture`: it checks the full
source tree and required manifests before copying, preserves authored prefabs and
configuration, and excludes generated caches. Command stages also reject a path
that would overwrite one of their file inputs with stdout/stderr.

## Choose the smallest useful feedback loop

Use native headless scenarios for gameplay assertions, physics state and save
continuation. They advance simulation without waiting for a display frame and
do not launch a browser or open GPU/audio devices. Use a meaningful game Rust
test for an isolated code contract; a successful test command with zero tests
does not establish gameplay behavior.

| Feedback needed | Existing path | Coverage limit |
| --- | --- | --- |
| First assertion after a Rust edit | `engine feedback --project GAME --request REQUEST.json` | Native dev compilation and supervised scenario/save checks; no paired publication |
| One gameplay regression | `engine scenario --project GAME --request REQUEST.json` | Native scenario assertions and requested save continuation |
| Game Rust tests and declared scenarios | `engine test --project GAME` | Native logic; no rendered or device behavior |
| Cross-runtime state and save compatibility | `engine verify --project GAME --mode iteration --output NEW_EVIDENCE` | Includes Node Wasm replay, but no browser or export |
| Actual target player | Full verification for web or native macOS | Target-specific rendering, input and device checks remain necessary |

The regular `scenario`/`test` paths still ensure a current, matching native/Wasm
project build after gameplay source edits. Iteration verification also builds
both runtimes. Selecting `--target macos` does not remove that shared build cost.
Use [native feedback](native-feedback.md) to avoid Wasm compilation and packaging
during the first local gameplay assertion. It leaves selected publications and
Studio unchanged. Separate source-edit-to-result time from already-built execution when
comparing native and browser feedback. Headless execution avoids browser startup
and reload work, but does not prove a particular end-to-end speedup.

Do not invoke a retained project executable as a shortcut to testing changed
source: it can run the last-good factory. Use the public project commands so
build freshness and selected application identity remain checked. Browser tests
are still needed for DOM focus, input capture, renderer admission and Web Audio;
native headless results do not substitute for them.

## Target selection

Web remains the default (`--target web`), with `--backend both` by default. Native
macOS uses `--target macos`; its default and only backend is `native`. Run that
target on macOS with an unlocked interactive desktop, GPU and audio output device.
Windows, Android and iOS are not yet targets of this coordinator; their existing
acceptance helpers remain separate.

```sh
engine verify --project /absolute/my-game --target macos --mode iteration \
  --output /absolute/iteration-evidence
engine verify --project /absolute/my-game --target macos \
  --output /absolute/native-evidence
```

Both targets reuse the development build, declared tests, authored UI, exact
native/Wasm scenario/save checks and source/build freshness guards. After the
explicit development build, they run `engine doctor` for the selected target;
its structured findings and repair guidance are retained. No implicit fallback
registry is used. Iteration mode does not export or open either target's devices.

Full macOS verification exports the project's entry scene with its own native
application factory, then `scripts/verify-native.py` reuses the desktop acceptance
payload and save/relaunch checks. It verifies package hashes and CPU admission,
presents real GPU frames, pauses and saves, restores the exact complete state in
a second process, and resumes exactly one tick in a third process. Saves live
inside the evidence directory under a unique verification app ID. This does not
exercise physical keyboard/mouse input, audible speakers, game-specific playability,
relocation, corruption rejection or signing/notarization. The broader desktop
export fixture still checks relocation and deliberate corruption separately.

Reports include `target`, resolved `backend`, structured `findings`, and separate
`package_integrity` and `native_runtime_and_saves` coverage. A package can pass
integrity while device execution fails. Such a run fails overall, leaves subsequent
checks unverified, and retains logs and saves; it never earns `full_acceptance`.
Native full acceptance means this declared scope passed on the current Mac, not
browser equivalence or other platform support. An authored `browser_check` config
is used only by the web target and is listed as untested on macOS; an explicit
`--browser-check` argument on macOS is rejected.

Verification reuses the project's warm caches and does not clean an actively
developed project. Disposable fixture owners must perform the normal
[build-storage teardown](build-storage.md) after their children stop.

## Complete declared suite

`engine test-suite --project ROOT` observes every scenario declared in `engine.toml`
without compiling, selecting an application or running game startup. It returns
ordered case paths, exact revisions, a manifest revision and a `suite_id` binding
all source bytes, declaration order and the canonical project root. `engine verify`
uses this operation before and after building. Scenario bytes are checked again
before replay and at completion; source/build guards cover the remaining stages.
Never refresh a conflicting pin just to continue an old verification run.

Run `engine test --project ROOT --compact` for Rust tests and bounded native
evidence from every declared scenario. HTTP `POST /api/test` and the MCP
`engine_test` tool accept `{"compact": true}`. All three run the original
suite and preserve its `suite_id`, assertion verdicts, state hashes and save
continuation checks. Cases with authored projection paths keep those fields.
Each compact case reports omitted details in `result.response`. Omit the
flag to use each scenario's authored response mode and inspect full snapshots.
If a full run returns `test_evidence_limit`, retry with `--compact` to run the
same declared cases within the 96 MiB suite budget. If compact output also
exceeds the budget, inspect the last completed case and the next declared case
using individual feedback requests. The partial suite report has no passing verdict.
See the [compact response contract](scenario-feedback.md).

On Workshop's unchanged 12-case suite, compact output reduced the public
report from 23.85 MB to 0.52 MB. The median command took 9.02 s versus
9.40 s for full output across four warm alternating pairs on one Mac. The
CLI, HTTP and MCP returned identical compact case results, including the
checkpoint continuation verdicts.

Within one `engine test` run, the scenario worker retains the parsed dependency
graph. It rechecks file bytes, paths, build settings and the selected package
after preparation and after gameplay. On Workshop's 12-case suite, those two
build checks each fell from about 115 to 76 ms. Seven alternating pairs on the
same dev build measured 4.85 versus 4.81 seconds for the complete scenario
phase. Changing a Rust source, declared test, scene or packaged stylesheet
during gameplay invalidated the run in all four cases.

Verification supports the manifest's maximum of **128 scenarios**, the ordinary
scenario limit of **100,000 ticks per case**, and an **8 MiB complete pinned suite**
(including encoded sources/requests). It does not inherit change evaluation's
eight-case, 10,000-tick-per-case or 20,000-tick-per-side limits. Those limits remain
on `engine change` plans. Both verification modes require every declared case;
no case is sampled or silently omitted. Keep regression cases in the manifest,
including proximity, partial progress and reset cases previously run separately.

Native tests and parity replay emit each case's path, one-based index, total and
elapsed time. Replay reports distinguish native execution, scene preparation and
Wasm parity/save continuation. The simulation report is updated at case/phase
boundaries, so an interrupted run retains its active case. A failed case records
its path, phase and error; `not_run` lists the remaining cases and the overall
result stays failed. Timings are observations, not coverage claims. The existing
per-child deadline still bounds the complete simulation stage.

## Sequence and failure behavior

1. Validate declared manifest paths without compiling. Create scene and scenario
   files before listing them in `engine.toml`; `manifest_input_missing` identifies
   the field and path. The runner does not invent placeholder passing tests.
2. Build/select matching development native and Wasm artifacts, then discover the
   project through the public CLI. At least one declared scenario is required.
3. Run `engine test`, checking both the transport envelope and `result.passed`.
   Failed assertions stop the workflow even when the transport returned `ok:true`.
4. Check every discovered authored scene using Rust UI layout at all configured
   viewports. Unexpected diagnostics stop acceptance before export; retain
   `ui/report.json` and each full layout.
5. Replay every declared scenario using the selected native and Wasm application.
   Require exact final snapshots and serialized save continuation in both runtimes,
   including loading the native save into Wasm. Retain `simulation/report.json`.
6. Verify selected build identity, SDK freshness and the authored-content guard.
   Iteration ends here with explicit skipped export/browser coverage. Full mode
   exports a fresh release player, preserving the selected development build.
7. Serve that package on an owned ephemeral loopback port. Verify WebGL and WebGPU
   independently at 1280×800; assert the exported build ID, submitted frames,
   advancing ticks, absence of runtime/browser/network errors and asset hashes.
   Resize the live player through the same UI viewports, check Rust diagnostics,
   and capture each viewport before running an optional game hook.
8. Recheck authored content, package bytes, selected development identity and
   retained release freshness. Only then mark the complete run passed.

No stage rebuilds or retries *after a detected change* to turn earlier evidence
into success. Stop editing, inspect the failed stage's logs, and run again into a
new directory. Partial output remains for diagnosis and must not be treated as an
accepted package. Each child command has a deadline (`--timeout`, 1800 seconds by
default); on Unix, timeout/interruption terminates the runner's own process group.
Windows terminates the direct child only. Browser phases have their own deadline
(`--browser-timeout`, 120 seconds by default).

The runner sequences its own commands; it does not lock out editors, unrelated
build processes or hostile writers. File/freshness guards are checked between
stages and cannot detect an edit that is reverted between observations. Public
build/export publication guards remain authoritative. Keep source quiescent while
running acceptance. Hidden/generated directories are excluded from the additional
content inventory; the engine independently tracks its declared build inputs.

The source guard also skips the tool-output directories `target/`, `node_modules/`,
`exports/`, `dist/`, `pkg/` and `test-results/`, and project discovery skips
`test-results/` as well, so logs and data files (for example `.log`, `.json`, `.txt`,
`.png`) may be written under `test-results/` while verify runs. Code-bearing files
(`.rs`, `.toml`, `.lock`, `.js`, `.mjs`, `.css`, `.html`, `.wgsl`) and symlinks there are
still build inputs and fail verify. Scenes and `engine.toml` inputs placed under these
directories are neither discovered as authored content nor guarded. A reused `--output`
is refused as `verification_output_exists` before anything runs.

## Project configuration and UI checks

The command automatically reads authored `verification.json` if present. `--config`
selects another authored project file; `--browser-check` overrides the configured
hook. Config and hook must stay outside generated/hidden folders and participate
in the source guard. No configuration is required for the default checks.

```json
{
  "browser_check": "tools/check-player.mjs",
  "ui": {
    "viewports": [[1280, 720], [390, 844], [844, 390]],
    "allow": []
  }
}
```

Omit `browser_check` until a real project hook exists. UI checks consume the
engine's existing layout diagnostics: clipped/offscreen UI, overflow, overlapping
controls and small hit targets. They also flag measured-text truncation and
unsupported glyphs. The default policy fails on every diagnostic. For intentional
scrolling or another reviewed exception, add an exact entity/code allowance:

```json
{"entity":"84000000-0000-4000-8000-000000000001","code":"ui_clipped","reason":"This row intentionally scrolls inside the inventory panel"}
```

Allowances apply to that UUID and code across scenes/viewports; they never suppress
other codes or a truncated diagnostic report. Every used allowance and its reason
remain in the report. Inspect before allowing: automatic suppression of scrolling
could hide an accidentally unreachable control. Viewports are configurable (1–16).

Authored inspection executes no game startup. Live inspection checks the initial
running state in each browser viewport; it does not visit every menu or gameplay
state. Browser viewport sizes include player chrome, so live content dimensions
can differ from the standalone authored canvas sizes. Reports retain actual layout
viewports. Legacy text without `engine.ui_text@1` has no font measurement; its box
is checked but glyph overflow needs a screenshot or game hook. These are layout
checks, not visual quality or accessibility certification.

## Native/Wasm parity and save continuation

Each scenario uses `checkpoint_at` when declared, otherwise its midpoint. This is
an **input-frame boundary**, from zero through `ticks`, not the simulation tick:
registered pause controls can freeze the clock while admitting resume input.
The native scenario's `continuation` result retains the serialized save envelope,
restored final snapshot and pass/fail result. The verifier also round-trips a Wasm
save through JSON and loads the native save into Wasm, checks both restored states
immediately, then replays the same remaining input frames. Every final snapshot
must match exactly; there are no ignored fields or numeric tolerances. First
mismatch paths and both snapshots are retained on failure.

A scenario with a `platform` section runs its mock host natively only: parity and save continuation replay the native result's `resolved_request` (the same scenario with the mock's messages merged into `actions`), and the verifier retains it as `case-N-resolved-request.json`. See [scenario inputs](scenario-inputs.md#platform-section).

Scene and world-session scenarios are supported, including admitted travel.
At least one declared case must continue after its checkpoint. Choose additional
cases or explicit boundaries for moving physics, held buttons, pause, active
effects and world travel. A midpoint alone does not cover every save state. Seeds
must fit the Wasm API's unsigned 32-bit range; unsupported seeds fail explicitly.

The `engine verify` coordinator checks these traces and one checkpoint per
case in the selected development build. It checks the exported player separately.
To compare the native and Wasm simulations used by a release, run the replay
below. Both checks compare final state and immediate restore state. They leave
intermediate native ticks and Wasm-to-native save import untested. Evidence
can include game progress.

## Replay the selected release

Use this after a release build to check gameplay and saves without switching
profiles or paying for a second compilation. From the SDK checkout, with a
current `target/debug/engine` and Node installed, choose a fresh output directory.

```sh
PROJECT="$PWD/examples/action-game"
mkdir -p test-results
node scripts/verify-simulation.mjs --current-release --project "$PROJECT" \
  --output test-results/release-replay --gzip-snapshots
```

The command reads `test-suite --with-build` in one observation (returning both the declared suite and current build status). It needs a current,
selected release with both native and Wasm payloads. If the last build used
`--native-only` (CLI, MCP `engine_build`, or HTTP `POST /api/build`), select a paired release with
`target/debug/engine build --project "$PROJECT" --profile release` first.
The replay never builds, exports or reuses earlier native verdicts.
It runs every declared case against the native worker at its verified
publication path. Node loads a private copy of the verified Wasm bindings.
Use regular verification for Rust tests, project diagnostics,
packaging and browser or native player coverage.

The worker runs against a temporary copy of the authored inputs. Omitting
`engine.toml` from that copy prevents a concurrent build from redirecting the
request to another worker. The original manifest remains part of the source
checks. Replay rejects symlinks in authored inputs and limits the copy to
512 MiB, 10,000 files and 64 MiB per file. The system temporary directory must
be outside manifest projects. Generated directories and hidden files stay out
of the copy. Keep evidence outside the game or under its `.engine/evidence/`
or `test-results/` directory. After replay the verifier rechecks both sets of
inputs, the selected publication and the suite, then removes the private copy.
On POSIX systems, stopping a replay with SIGINT or SIGTERM lets the verifier
remove the copy and record the signal in `report.json` under `interrupted`.
This can wait for the active native command or Wasm case. A forced kill
cannot run cleanup.

Read `passed` in `report.json` and the command's exit status. On failure check
`cases[].stage`, `diagnostic`, `error` and `not_run`. Reports, requests and logs
stay readable. `--gzip-snapshots` compresses successful native replies, world
bundles and Wasm saves to `.json.gz` and records byte counts in
`snapshot_storage`. A failed native command keeps its original stdout in
`case-NNN-native.json`, even when the process stopped partway through writing.
Omit the flag for plain JSON throughout.

To [compare releases on the same suite](../reference/benchmarks.md),
retain each publication along with this output. The case rows pin the SHA-256
of each native reply and world bundle before compression. Keep `suite.json`,
`build.json` and the case files together.

## Browser readiness and game-specific checks

Use `--backend webgl` or `--backend webgpu` to narrow an explicitly recorded check.
`both` is the default and requires both; it never silently falls back. `webgl2` is
accepted as an alias for `webgl` by these verification scripts. The player's URL
still uses `backend=webgl`, `webgpu` or `auto`.

Browser readiness means `window.enginePlayer.ready` resolved after asset admission
and the first submitted frame. The runner waits for the observation API before
awaiting that promise. Do not use `networkidle` as a game readiness condition:
polling or background requests can keep the network busy after a usable frame.
Startup errors and readiness deadlines are retained per backend, with screenshots
when capture is possible. Browser contexts and the static server are closed.
Requests cancelled by Chromium (`net::ERR_ABORTED`, including obsolete requests
during reload) are retained separately from network failures. They do not bypass
readiness, advancing-frame, runtime-fault or final build/backend identity checks.

Default browser checks establish launch/render/tick health. They do **not** prove
gameplay completion, physical audio output, enjoyment or performance. Simulation
parity is established by the separate scenario stage above. Add game-specific acceptance through a trusted
ES module under the project's authored `tools/` directory:

```js
// tools/check-player.mjs
import assert from 'node:assert/strict';

export async function check({ page, backend, output }) {
  await page.keyboard.press('Enter');
  await page.waitForFunction(
    () => enginePlayer.snapshot().resources['my_game.run@1'].phase === 'running',
  );
  await page.keyboard.down('ArrowRight');
  try {
    await page.waitForFunction(
      () => enginePlayer.snapshot().resources['my_game.run@1'].reached_exit,
    );
  } finally {
    await page.keyboard.up('ArrowRight');
  }
  assert.equal(await page.locator('#error').isVisible(), false);
  return { checks: ['start and reach exit'], backend };
}
```

Replace those resource names and assertions with the actual game's contracts.
Throw on failure or return an object with `passed: false`; other return values are
retained as evidence.
Use physical keyboard/pointer input and read-only snapshots. Include partial-run
save/reload/continuation, pause under held input, restart, and win/loss where
applicable. The hook is trusted local code and participates in the source guard:

```sh
python3 scripts/verify-game.py --project /absolute/my-game \
  --output /absolute/my-game/.engine/evidence/acceptance-02 \
  --browser-check /absolute/my-game/tools/check-player.mjs
```

To check an already exported package without compiling or selecting a build:

```sh
node scripts/verify-player.mjs --export /absolute/player \
  --output /absolute/browser-evidence-01 --backend both
```

Run the workflow failure-path tests with `python3 scripts/check-verify-game.py`.
`node scripts/check-verify-player.mjs` additionally exercises readiness rejection,
deadlines, polling, mismatched build IDs and failing hooks in controlled browser
fixtures. `node scripts/check-verify-simulation.mjs` exercises exact mismatch and broken
continuation rejection. All three are included in CI.
These exercise failed assertions, source/SDK/build changes, mismatched browser
evidence, modified Wasm output, malformed command responses and deadlines; they
are distinct from real browser and compiler integration checks.

## Recorded playtests

[Playtest recordings](playtest-recording.md) promote into ordinary manifest test
cases with an optional `playtest` extension. Native execution and Wasm parity both
restore its compatible checkpoint (or start fresh), apply ordered pause controls
at input-frame boundaries, and check optional exact hashes. Explicit regression
assertions run through the existing scenario evaluator. `checkpoint_at` remains
an input-frame boundary; save continuation covers the same control sequence.
A recording does not grant full acceptance or bypass original scene/build guards.

### Integer UI grid cases

A grid scene needs measured device facts in `verification.json`'s `ui.devices`,
one entry for each `ui.viewports` entry, in the same order. Each device declares
`surface` in physical pixels, `scale` in points-to-pixels, `pixel_k` (an integer
fit, or `null` for ordinary world rendering), and optional `align` in physical
pixels. For example:

```json
{"ui":{"viewports":[[390,844]],"devices":[{"surface":[1170,2532],"scale":3,"pixel_k":null}]}}
```

The verifier passes those facts to the shared Rust solver. Grid reports use their
resolved integer viewport; the report retains the requested viewport and device
facts as evidence. Missing device facts fail grid verification rather than treating
source-only unit coordinates as device acceptance. Ordinary scenes keep the
existing viewport-only policy.
