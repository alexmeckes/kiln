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

## Freshness and cache ownership

The coordinator resolves the locked dependency graph, rejects path dependencies
outside the project/SDK and observes current source and build settings. It uses
the same pinned toolchain, dev profile, factory identities and private
`.engine/target` as ordinary builds. Cargo decides dependency reuse; feedback
never runs a last-good executable after a failed compilation. This route needs
native Rust prerequisites, not wasm-bindgen or an installed Wasm target.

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
behavior. A headless native result establishes none of those device properties.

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
