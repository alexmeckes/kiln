# Native gameplay feedback

After a gameplay Rust edit, use a native headless scenario for the first useful
assertion. This compiles the project's **dev native application only**, then runs
the existing scenario and optional JSON save-continuation checks:

```sh
target/debug/engine feedback --project /absolute/game \
  --request /absolute/game/tests/advance.scenario.json --timeout-ms 10000
```

The request is the ordinary [scenario request](scenario-feedback.md). Check
`result.passed`; failed assertions also give the CLI a nonzero exit status.
`result.scenario` contains the usual result, including the selected response mode
and `continuation` when requested. `scope:"native_feedback"` and
`acceptance:false` distinguish this local check from full verification.

MCP `engine_feedback` and HTTP `POST /api/feedback` call the same `Project` method.
Their request is `{"scenario": SCENARIO_REQUEST, "timeout_ms": 10000}`; the deadline
is optional and accepts 100–120000 milliseconds. HTTP retains the 10000-tick cap.
The deadline covers game registration, validation, startup and stepping in the
worker, including source rechecks. Cargo compilation is outside this deadline.
Game code remains trusted Rust; process supervision is not a security sandbox.

Add [scenario `ui_observations`](scenario-feedback.md#observe-live-ui-at-input-boundaries)
to assert live HUD text, visibility, geometry and interaction eligibility at chosen
input-frame boundaries. These use the same running state and save continuation;
no Wasm build or player window is needed. Authored pre-startup layouts remain
available through [native authoring](native-authoring.md).

For visual feedback, add [`--captures CAPTURES.json`](native-feedback-capture.md)
to a single request. This opts into the shared native offscreen renderer and UI
painter at requested input boundaries. Ordinary feedback opens no GPU devices.

## Keep scene and HUD edits fast

Load editable scenes and prefabs as files. A Rust `include_str!` or
`include_bytes!` makes the referenced content a build input, including when
the macro is inside a test module. For unit tests, load the file at test
runtime using a path relative to `env!("CARGO_MANIFEST_DIR")`.
Keep compile-time includes for data you intend to embed in the binary.

For a warm content-only edit, check `result.cargo_output.messages.compiled_artifacts`.
It should be zero when the compiled inputs and native feature set stay the same.
Check the assertion against the new value or compare the requested HUD pixels.
A fresh executable hash by itself cannot show that the edit took effect.

Run the [Workshop edit check](../scripts/check-workshop-edit-loop.py) on a fresh
output directory to measure the command from writing the edit through receiving
the assertion or PNG.

```sh
python3 scripts/check-workshop-edit-loop.py --output /tmp/workshop-feedback-run
```

The check warms each route, then changes its input three times. It checks the
edited value, save continuation, screenshot receipts, and the identities and
Cargo compilation counts. The JSON report records individual wall times and
Cargo commands. Add `--check-invalidation` to confirm an unchanged worker
succeeds and that same-size, same-timestamp edits to Rust or a literal dependency
after startup admission reject the result. The check uses one private project
cache and removes it after the run.

On one shared Apple M5 Pro, the following medians used the same private cache
for both revisions. First-time compilation was excluded.

| Workshop edit | Before | After | Rust artifacts compiled per edit |
| --- | ---: | ---: | ---: |
| Carriage roughness to assertion | 5.79 s | 4.21 s | 2 → 0 |
| Focus HUD color to 801 × 450 Metal PNG | 6.04 s | 4.43 s | 2 → 0 |
| Rust Focus duration to behavior assertion | 5.51 s | 5.65 s | 2 → 2 |

For the scene edit, native Cargo fell from 1.49 s to 0.24 s. The remaining
worker round trip took 2.38 s and the coordinator's integrity checks took 1.27 s.
Across 12 observations per implementation on identical source bytes, source
inspection fell from 410 ms to 374 ms with the same identity. Warm content
feedback still exceeds the 1 s assertion and 2 s image targets on this machine.

A follow-up measured command-local dependency resolution on the same Workshop
edits. The old and new CLIs ran in both orders on one warm project cache. Each
column pools six timed edits per row, excluding warmups.

| Workshop edit | Full resolution at each check | Reuse resolution within the command |
| --- | ---: | ---: |
| Carriage roughness to assertion | 3.27 s | 2.74 s |
| Focus HUD color to Metal PNG | 3.87 s | 3.06 s |
| Rust Focus duration to behavior assertion | 4.56 s | 3.92 s |

Host load varied. The first block pair took 3.10 s then 3.22 s for the scene
edit. In the reversed pair the new CLI took 2.40 s and the old CLI took 3.50 s.
All corresponding edits produced identical state hashes and HUD pixels.
On identical source bytes, resolving the graph took 367 ms and rechecking it
took 112 ms (six samples each).

## Check a batch with one build

```sh
target/debug/engine feedback --project /absolute/game --batch \
  --request /absolute/game/.engine/scratch/batch.json --timeout-ms 30000
```

The batch file contains explicit, named scenarios:

```json
{
  "cases": [
    {
      "id": "advance-and-restore",
      "scenario": {
        "path": "scenes/main.scene.json",
        "ticks": 60,
        "checkpoint_at": 17,
        "assertions": [{ "path": "/tick", "op": "eq", "value": 60 }],
        "response": { "mode": "compact", "paths": ["/tick", "/fault"] }
      }
    }
  ]
}
```

MCP `engine_feedback_batch` and HTTP `POST /api/feedback/batch` take that object
plus optional `timeout_ms`. CLI `--timeout-ms` takes precedence over a value in
the file. The capability is `feedback.native_batch`.

Each invocation resolves dependencies and builds native dev once. One supervised
worker pins every case's scene or world before any case starts, then creates a
fresh `Simulation` or `WorldSession` for each case. Cases with the same mode and
authored path share the validated immutable source model within that admission.
Each case still validates its own inputs, seed, assertions and checkpoint request.
Runtime entities, resources, input state and save continuations are not carried between cases. Trusted Rust
process-global state is shared, as in the ordinary test suite; this is not
process isolation between cases. No persistent worker, new cache, or paired
publication is created.

The deadline covers the **entire worker**, including registration, admission,
all cases and final source checks. It is not renewed per case. Stopping the
coordinator closes the parent-lifetime pipe and stops the worker, even in a stuck
callback. Timeout, cancellation or invalidation produces no completed batch
result. Compilation is outside the worker deadline.

All original source observations, compiled identities and executable bytes are
rechecked before returning. Admission and final checks reread each distinct
original source observation under the normal project and scene locks. For scene
cases, exact byte hashes avoid reparsing unchanged content; changed bytes, missing
files and pending transactions invalidate the result. Session checks still resolve
the full graph and validate its assets. There is no reuse across invocations.
The ordinary declared test suite uses the same preparation and recheck path.
A change to a later case's scene while an earlier case is running invalidates the
batch; later cases never silently adopt a newer scene. Requests are embedded immutable values read once, not references to live
scenario files. This explicitly selected batch does **not** claim coverage of
`engine.toml.tests`; full verification still pins the declared suite separately.

Bounds: 1–50 cases, unique nonblank IDs of at most 128 UTF-8 bytes, at most 100000
total requested input ticks (10000 over HTTP), and a 100–120000 ms worker deadline.
Save continuation may execute additional simulation steps. Retained case evidence
is limited to 96 MiB; use compact responses for large batches. Oversized evidence
fails the batch instead of dropping cases or claiming partial success.

The result has `scope:"native_feedback_batch"`, `acceptance:false`, `case_count`
and ordered `cases`. Each case retains its `id`, `elapsed_ms`, `outcome` and either
`result` or `error`. Assertion failures and returned runtime errors allow later
cases to run; panics and stuck callbacks abort the worker. Overall `passed` is
true only when every case passes. The CLI exits nonzero otherwise.

`timings_ms` separates dependency resolution, native Cargo, coordinator integrity
checks and worker round trip. Nested worker timings separate registration,
admission, execution and source rechecks. `preparation` and
`admission_source_recheck` are subregions of admission, allowing repeated-source
work to be measured separately from build/executable integrity checks. Worker
phases are part of round-trip time, not additive to it. The legacy `scenario`
region also includes final coordinator rechecks. These timings describe headless feedback, not frame rate.

Repeat the comparison on the existing owned counter fixture:

```sh
python3 scripts/check-native-feedback-batch.py \
  --owned-project test-results/EXISTING_COUNTER_PROJECT \
  --output test-results/NEW_BATCH_CHECK --controls
```

The helper compares 1, 10 and 50 cases, alternates route order between samples,
checks exact repeated state hashes and save continuation, and reports cold warmup
separately. Add `--mode batch --mixed-scene scenes/stress.scene.json` to alternate
with another existing scene and compare each result with its own single-case
reference, including save continuation. `--controls` temporarily edits the owned fixture to check stale-code
rejection, failed builds, per-case errors, concurrent edits, deadlines and parent
cancellation. It restores source bytes and runs storage cleanup in `finally`.
Use `--keep-build-cache` only for an immediate follow-up. Shared-host measurements
are not isolated performance guarantees. Native/Wasm verification remains the
acceptance gate. See the [recorded comparison and failure checks](native-feedback-batch-acceptance.json)
for measured timings, build identities and cleanup. The follow-up
[source-preparation acceptance](scene-preparation-acceptance.json) records batch-local
reuse, mixed-scene results, deletion checks and native/Wasm save parity.

## Freshness and cache ownership

The coordinator resolves the locked dependency graph, rejects path dependencies
outside the project/SDK and observes current source and build settings. It uses
the same pinned toolchain, dev profile, factory identities and private
`.engine/target` as ordinary builds. Cargo decides dependency reuse; feedback
never runs a last-good executable after a failed compilation. This route needs
native Rust prerequisites, not wasm-bindgen or an installed Wasm target.

In a single feedback command, the coordinator and worker each resolve the source
dependency graph once. Each later check enumerates the current source trees and
hashes their bytes, including external local crates, literal includes and Cargo
configuration. It also checks the declared build environment, implicit build
scripts and the original path segments for symlinks. This lets each process reuse
its parsing decisions for identical inputs. A changed input invalidates the
original request even when the edit preserves file size and timestamp. The plan
expires when the command ends.

A build-selection guard serializes managed builds through execution. The child
checks the compiled simulation/authoring identities and observes the scenario's
original content. Source locks are released before callbacks. Fresh source,
executable and scenario checks run again after execution; changed inputs invalidate
the result instead of repinning it. File timestamps alone do not establish source
freshness. The hidden worker uses the existing bounded, deadline-supervised
process protocol. A guarded `main_entry_with_application(game::application)`
wrapper arms the parent-lifetime channel before invoking the factory.

Feedback writes Cargo artifacts, but **does not create or select a publication**,
change `build-status.json`, refresh authoring guards, or update a running Studio
service. Existing selected builds may therefore remain stale afterward. Normal
`scenario`, `test`, discovery, export and verification retain their existing
coherent native/Wasm build and freshness contracts. Feedback artifacts live in
the already owned Cargo cache; there is no separate retained build history.

To discover and wire new contracts before Wasm compilation, use the explicit
[native authoring](native-authoring.md) route. It shares the native build path and
existing guarded scene transactions; it does not refresh the selected browser.

Exact saves remain bound to the simulation identity, runtime catalog and initial
content. Dev feedback is not a release-save migration path. The ordinary
`checkpoint_at` scenario check serializes and restores state in the same build;
changing simulation code does not make old checkpoints compatible.

## Acceptance and measurement

After local feedback passes, run the matching-build gate:

```sh
target/debug/engine verify --project /absolute/game --mode iteration \
  --output /absolute/game/.engine/evidence/NEW_DIRECTORY
```

This still builds both runtimes and checks exact native/Wasm state and save
continuation. Use full target verification for rendering, input, audio and device
behavior. Ordinary headless feedback establishes none of those device properties;
optional captures establish only the recorded native GPU images.

The repeatable edit check uses an explicitly owned existing counter fixture:

```sh
python3 scripts/check-native-feedback.py \
  --owned-project test-results/EXISTING_COUNTER_PROJECT \
  --mode native --output test-results/NEW_NATIVE_FEEDBACK
```

It warms one private cache, changes the multiplier before every timed sample
(including same-size/mtime edits), checks gameplay assertions and JSON save
continuation, probes compiler failure, a well-formed stale factory identity, stuck registration,
concurrent code/scene edits and missing wasm-bindgen, then restores the source. It checks that
native feedback leaves the selected publication unchanged. `--mode paired`
measures the ordinary scenario path. Cold warmup and restoration are excluded
from the sample median. Load averages are retained; shared-host wall times are
observations, not isolated performance guarantees. All owned child groups are
reaped and `finish_proof` runs in `finally`. Retain the cache only with explicit
`--keep-build-cache` for an immediate follow-up, and clean it afterward.

The [acceptance record](native-feedback-acceptance.json) records the existing
fixture and source hashes. On the recorded shared Mac, three changed-code
samples using the same SDK measured a 5.406-second median through ordinary
paired `scenario` and 3.262 seconds through `feedback` (39.7% lower observed wall
time). Cold cache warmup is excluded. The paths ran sequentially under changing
host load; this is evidence of this fixture's edit loop, not an isolated benchmark
or a claim about runtime frame rate. Each native sample compiled only the game
and native wrapper, with no Wasm or packaging phase. Paired verification remains
mandatory for acceptance.
