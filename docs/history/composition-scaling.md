# Runtime composition and scaling

The `engine_physics2d` composition fixture exercises existing engine primitives
together, without adding a game or changing their contracts. It runs 8, 32 and
64 actors in separate XY lanes on one shared navigation grid. Every actor is
spawned at runtime, navigates through the real circle motor and Rapier, reaches
destinations, switches destination through the public request API, plays a
looping sprite animation and owns repeating and lifetime timers.

At tick 33, half the actors queue destruction; the next boundary applies it and
cancels their owned repeating timers. The fixture acknowledges terminal timers
and deferred receipts. Surviving actors continue through tick 72. Assertions
check each actor's movement, arrival, animation and request activity, destroyed
state absence, and surviving timers and navigation. This deliberately avoids
dense-crowd collision policy; it is not a crowd or rendering benchmark.

## Correctness

```sh
node scripts/check-composition-scaling.mjs test-results/NEW_COMPOSITION_PROOF
```

The helper requires 12 GiB free, pinned Rust/wasm-bindgen and Node. It uses the
shared SDK Cargo target and creates no game project or private build cache.
Native release and Node-Wasm release results must match at every tick, including
complete snapshots and solver checkpoints. Saves at ticks 1, 12, 33, 34 and 60
cover runtime spawn, timers, pending destruction, cleanup and surviving work.
Every remaining tick after each JSON checkpoint restore must match the original
execution exactly. Reports and compressed complete traces remain in the fresh
output directory; the active SDK cache is retained under the storage policy.
The Wasm export runs in a child Node process bounded to 600 seconds and 256 MiB
of stdout; the report distinguishes completion, timeout and worker failure.

The sprite texture is a CPU-only placeholder. No renderer, browser input,
window, audio or physical-device behavior is established by this proof.

## Native performance

```sh
cargo build --release --locked -p engine_physics2d \
  --example composition_scaling_bench -j2
target/release/examples/composition_scaling_bench --runs 3 > REPORT.json
```

One complete warmup per count precedes retained samples. Each round separately
executes ordinary elapsed-time measurement, allocation counting and the existing
`Engine::step_profiled` phase/system instrumentation. With multiple rounds, mode
order rotates. All executions compare every complete snapshot and checkpoint to
the warmup, outside tick timing. Startup, final checkpoint creation and final
restoration are reported separately. Allocation counters record requested bytes
and allocation/reallocation calls, **not** retained heap, leaks or process RSS.

Tick samples retain their lifecycle stage: spawn, all actors, queue destruction,
destruction, or survivors. Do not hide the structural spikes in a steady-state
median, sum overlapping profile totals, or interpret these CPU costs as FPS.
Observation and comparison between ticks also affect caches; keep the protocol
identical when comparing versions.

For an optimization, build and retain the baseline executable before changing
production code. Build the candidate with the **same fixture and benchmark
source** and retain that executable too. Stop compilation and competing proofs
before running:

```sh
python3 scripts/compare-composition-scaling.py \
  --baseline /absolute/retained-baseline \
  --candidate /absolute/retained-candidate \
  --gzip-snapshots \
  --output test-results/NEW_COMPOSITION_COMPARISON
```

The default is three alternating binary pairs. Each process uses one warmup and
one measured round per actor count, with elapsed/allocation/profile mode order
fixed for that round. The helper rejects failed/debug workloads, incomplete
samples, invalid clocks, missing attribution and changed authoritative state.
It compares every tick's complete-state digest and the complete final state,
checks executable hashes before and after execution, and retains raw reports.
`passed` means the evidence is comparable. A slower candidate can still pass.

Use `--pairs 4` for two runs in each order, or `--candidate-first` to reverse
the starting order on a repeat. On a busy machine, pass the same executable
for both paths in a separate directory to measure noise. The report flags
identical binary hashes with `same_executable: true`.

Read `paired_timings` by actor count and lifecycle stage. For each pair the
helper subtracts the baseline time from the candidate time. It reports the
median of those differences in milliseconds and counts faster, slower and
tied pairs. Negative values favor the candidate. For example, if three of
four pairs improve but the difference is comparable to the same-binary
control, repeat on a quieter machine before attributing a gain to code.
`summary` keeps the separate per-process measurements for each binary.

`--gzip-snapshots` compresses the process reports only after all timed runs
and state comparisons pass. Allow space for the plain files during the run.
The helper checks every decompressed file byte for byte before removing
any plain copies. `sample_sha256` covers the original process output in
both modes. `snapshot_storage` reports the byte counts.
The top-level `report.json` and logs remain readable. Omit the flag for
plain JSON throughout.

The native fixture lives in
[`examples/support/composition_scaling.rs`](../../crates/engine_physics2d/examples/support/composition_scaling.rs).
The navigation scene validator's immutable-call grid decode reuse is covered by
`cargo test -p engine_physics2d --lib scene_validation_tests --locked -j2`, which
compares complete ordered diagnostics against the former loop, including
malformed, missing, shared and subsequently changed sources.

To isolate that validator from the rest of the engine and compare the old loop
and memo in the same process, run the ignored release diagnostic with no other
builds or proofs active:

```sh
cargo test -p engine_physics2d --lib scene_validation_benchmark \
  --release --locked -j2 -- --ignored --nocapture --test-threads=1
```

Its `NAVIGATION2D_SCENE_BENCHMARK` JSON line retains seven alternating pairs of
100 calls per arm after one warmup pair, complete diagnostic equality, and
separate results for 8/32/64 followers sharing a 528-cell grid. This isolates
reference validation; it does not measure complete engine ticks.

## Immutable validation attribution

The separate diagnostic uses the same composition fixture at tick 16, with all
actors alive. It measures scene encoding, frozen-scene model validation,
complete world validation, and individual complete-world restore callbacks:

```sh
cargo build --release --locked -p engine_physics2d \
  --example composition_validation_bench -j2
target/release/examples/composition_validation_bench --samples 100 > NEW_REPORT.json
```

Omit `--actors` to measure all three counts, or select `--actors 8`, `32` or `64`.
`--samples` accepts 1–1,000 elapsed samples per operation; the default is 100.
Unknown or repeated flags, missing values and invalid bounds fail with a nonzero
exit code. A successful report must also contain `passed: true` and
`profile: "release"`.

Each operation has five warmups, retained elapsed samples and one separate
allocation sample. Allocation fields count requested bytes and calls, not live
memory. Scene encoding includes runtime component serialization, wire-number
checks, document construction and destruction of the resulting temporary scene.
Frozen model validation includes component, asset-reference, hierarchy and
registered scene checks. World validation also performs its internal component
projection, runtime invariants and resource validators. That internal projection
may omit eligible live payloads; the public scene-encoding probe remains complete.
These inclusive rows overlap; do not add them or treat their difference as a precise
measurement of an individual callback.

`restore_validation.callbacks` contains one row per actual registered restore
callback, identified by its zero-based registration index. The current fixture
registers 15 callbacks; `callback_count` records the count from the constructed
engine. Indices are local to that exact built engine, not stable API names or
inferred function identities. These are complete-world invariant callbacks,
distinct from the model's registered scene validators. They must be pure,
bounded and read-only because the diagnostic repeats them.

Each callback row has the same five warmups, separate elapsed and allocation
samples, and original callback result. `ordered_pass_inclusive` runs every
callback in registration order through the same indexed diagnostic dispatch.
A callback error aborts the diagnostic; successful rows record `result: "passed"`.
A successful isolated callback does not establish complete-world validity.
Individual rows do not sum precisely to the ordered pass because their warmups,
cache effects and surrounding observations differ.

Per-component rows time a batch containing every instance of that type. The
`serialization.to_value` probe resolves actual typed ECS references before
timing, then measures `serde_json::to_value` and destruction of its result, with
a separate allocation sample. No cloned or reconstructed typed value is used.
Outside timing, each result's serialized bytes must equal its corresponding
live scene value's bytes, preserving finite numeric bits, signed zero and
integer/float representation. `compact_json_bytes` records the untimed sum of
those component payloads.

These serialization probes exclude wire-number checks, ECS membership lookup,
document map/key/label construction and document teardown. Their timings do not
sum to a precise full-scene phase; subtracting their sum from scene encoding
does not isolate any one omitted operation.

Standalone registered validation includes semantic and asset checks, but does
not use the model validation context's shared decoding. The explicit borrowed
decode and clone-then-decode rows execute only the matching Rust type decoder,
without semantic checks or shared decodes. These rows are attribution probes,
not additive measurements of the actual model validation loop. No individual
registered scene-validator timings are exposed by this diagnostic. Decoder
timings include destruction of the decoded values; model and world validation
also include teardown of their temporary validation data.

Outside timing and allocation counting, complete snapshot/checkpoint guards run
after each restore callback's measurement batch and after the ordered pass.
Every trial also checks unchanged complete state after the other read-only
operations, restores a JSON-roundtripped tick-16 checkpoint
to the same complete state, and compares every remaining tick through tick 72.
The report retains complete frozen and final observations and final semantic
assertions. Ordered diagnostics must remain equal to the original valid scene's
empty diagnostic list; malformed-input equivalence needs the subsystem tests.

For before/after attribution, retain each executable, source hashes and raw
reports. Keep this diagnostic source, the composition fixture, sample count and
build settings identical between binaries; alternate their execution order with
no competing builds or proofs. The complete-tick comparison helper above expects
the full-tick report format and does not consume this diagnostic's reports.
Attribution is separate from full-tick latency and native/Wasm conformance, and
does not establish rendering or device performance.

## Recorded result — 2026-10-26

On the local Apple M5 Pro, validation was the largest profiled phase in the
initial 64-actor workload: about 1.56 ms, versus 0.36 ms for the physics system.
Navigation scene validation decoded the same 528-cell grid separately for every
follower. A call-local memo now shares that decode, including failed decodes;
it retains no data across validation calls and changes no registered contracts.

Seven same-process alternating pairs reduced the isolated 64-follower reference
validator from 0.2006 to 0.0336 ms per call. The final four-pair composed repeat
recorded these medians of process statistics during ticks 2–32:

| Actors | Complete tick before → after | Requested allocation bytes/tick before → after |
| --- | ---: | ---: |
| 8 | 0.6630 → 0.6541 ms | 1,394,245 → 1,264,965 |
| 32 | 2.4586 → 2.3400 ms | 4,818,231 → 4,243,687 |
| 64 | 4.8716 → 4.7689 ms | 9,367,167 → 8,197,439 |

The 64-actor allocation reduction is about 12.5%; it is allocation traffic,
not a 12.5% reduction in live memory. Full-tick benefits are modest and noisy:
the initial three-pair comparison instead recorded 4.9590 → 5.5798 ms at 64
actors. An unrelated CPU-heavy geometry workload was observed during that run.
The repeat began after it ended and all owned builds/proofs stopped, but GUI and
audio applications remained active. Both comparisons are retained; neither
establishes a general engine or frame-rate speedup. Validation and restore
checking remain substantial costs; these results do not justify a parallel ECS
scheduler by themselves.

All 216 complete sampled states and 660 restored continuation comparisons per
host passed on native and Wasm. Seven ordered-diagnostic differential tests,
37 existing navigation regression tests, the composition test, Clippy and format
checks passed. The [acceptance record](../evidence/composition-scaling-acceptance.json)
retains executable/source identities, both timing comparisons, isolated samples,
proof scope and storage outcomes. Raw reports, complete compressed traces and
the retained executables live under `test-results/composition-scaling-20261026/`.

## Validation follow-up — 2026-10-26

The immutable-state breakdown found that JSON scene construction and teardown
cost slightly more than model validation. Broad projection reuse had already
regressed in earlier experiments, so this change removes a narrower repeated
operation: raw physics2d and navigation scene checks now deserialize built-in
types directly from borrowed JSON instead of cloning each JSON tree first.
Registered component validators already used borrowed decoding; their isolated
clone-versus-borrowed probe is not evidence of another clone in that pipeline.
No validation callback, semantic check, wire check, ordering or save contract
was removed, and no new cache or public registration API was added.

Four alternating release pairs on the local Apple M5 Pro measured these frozen
tick-16 medians of process medians, including temporary-data teardown:

| Actors | Model validation before → after | Inclusive world validation before → after |
| --- | ---: | ---: |
| 8 | 0.0940 → 0.0815 ms | 0.1846 → 0.1687 ms |
| 32 | 0.3078 → 0.2558 ms | 0.6545 → 0.6106 ms |
| 64 | 0.6032 → 0.4966 ms | 1.2972 → 1.1963 ms |

At 64 actors, model validation was 17.7% faster and requested allocation bytes
fell from 593,787 to 168,899. Inclusive world validation was 7.8% faster, with
2,433,841 → 2,010,313 requested bytes. All four 64-actor pairs improved these
timings, but one eight-actor pair regressed. Encoding remained unchanged in code
and allocations (1,828,438 requested bytes), while observed time rose from
0.6475 to 0.6702 ms. It remains a substantial cost, not an optimized phase.

The separate four-pair complete-tick comparison was much less decisive:

| Actors | Tick median before → after | Tick p95 before → after | Requested bytes/tick before → after |
| --- | ---: | ---: | ---: |
| 8 | 0.6331 → 0.6330 ms | 0.7519 → 0.7370 ms | 1,264,965 → 1,196,605 |
| 32 | 2.3235 → 2.2866 ms | 2.7520 → 2.6438 ms | 4,243,415 → 4,022,879 |
| 64 | 4.6121 → 4.5537 ms | 5.2592 → 5.3563 ms | 8,196,847 → 7,773,591 |

These rows cover ordinary ticks 2–32; retained reports separate spawn, queued
destruction, destruction and survivors. At 64 actors the median improved 1.3%
but p95 worsened 1.8%; the eight-actor median was effectively flat. Allocation
traffic fell 5.2% at 64 actors. Keep this as a measured validation/allocation
improvement, not a general complete-tick latency or frame-rate claim. Builds and
owned proofs were stopped during timing; unrelated GUI/audio applications were
still active. Neither benchmark establishes retained heap or RSS reductions.

Eleven ordered-diagnostic tests compare against the original owned-decoding
loops, including malformed/default values, numeric forms and signed-zero bits,
hierarchy failures and changed sources on subsequent calls. The existing physics,
top-down movement and navigation suites provide 38 further regression tests.
The [follow-up acceptance record](../evidence/composition-validation-acceptance.json)
retains source/binary identities, native/Wasm continuation evidence, both timing
matrices and storage scope. Raw reports and retained executables are under
`test-results/composition-validation-20261026/`.

## Serialization audit — 2026-10-26

The next pass added per-component serialization probes to the existing
diagnostic. It retained **no production optimization**: the candidate did not
improve complete-tick performance convincingly and was reverted.

Four baseline diagnostic processes measured these 64-actor component batches
from actual ECS references, with 100 samples per process and temporary-value
destruction included:

| Component | Median serialization time | Allocation calls | Requested bytes |
| --- | ---: | ---: | ---: |
| Navigation agent state | 0.2128 ms | 6,848 | 581,504 |
| Sprite animation | 0.0733 ms | 2,752 | 364,160 |
| Animation observations | 0.0437 ms | 1,856 | 302,592 |
| Top-down motor | 0.0440 ms | 1,472 | 113,536 |

Complete scene encoding measured 0.6654 ms and 1,828,438 requested bytes.
These isolated batch timings exclude membership lookups, wire checks and the
outer document maps; they cannot be summed or subtracted for a precise phase
breakdown. The initial single-process diagnostic recorded higher times
(0.2621 ms for navigation state and 0.8723 ms for scene encoding); it is retained
as preliminary evidence, not substituted into the alternating comparison.

The existing encoder already serializes each component once from a reference.
Most allocations belong to the owned JSON representation, not a redundant typed
clone. Reordering public struct fields would change positional deserialization
and direct serialization formats. Outer-map bulk construction and projection
reuse were already rejected in [earlier experiments](performance.md#validation-and-projection-audit--2026-10-19).
No specialized serializer or new cache was introduced to bypass these contracts.

The tested candidate replaced three numeric conversions in the existing
post-serialization wire check with one mathematically equivalent `as_f64`
comparison. It preserved complete values, callback ordering and serialization
error precedence. Four alternating diagnostic pairs improved 64-actor encoding
by 1.44%, but inclusive world validation changed only 0.28% and encoding
allocations were identical. Four separate complete-tick pairs failed the
predeclared performance gate:

| Actors | Tick median before → candidate | Tick p95 before → candidate |
| --- | ---: | ---: |
| 8 | 0.6222 → 0.6337 ms | 0.7332 → 0.7555 ms |
| 32 | 2.2925 → 2.2771 ms | 2.6514 → 2.7638 ms |
| 64 | 4.5198 → 4.5212 ms | 5.2300 → 5.2539 ms |

At 64 actors the median was effectively flat and p95 worsened 0.46%, with mixed
individual pairs. Eight-actor median worsened 1.85%, and 32-actor p95 worsened
4.24%. Allocation traffic was effectively unchanged. No selective repeat was
used to replace these results; unrelated GUI/audio processes remained active,
while owned builds and proofs were stopped during timing.

The original numeric predicate remains. Four direct contract tests now protect
safe-range boundaries and float neighbors, nested values, completed custom JSON
semantics, and codec error precedence/order. The temporary frozen-predicate
self-comparison and random differential test were removed after reversion.
The [serialization audit record](../evidence/composition-encoding-audit.json) retains the
candidate patch identity, original and final checks, timing matrices, component
allocation evidence and storage inventory. Raw evidence is under
`test-results/composition-encoding-20261026/`. This pass adds measurement and
regression coverage, not a runtime speedup.


## Live validation projection — 2026-10-26

Live world validation now borrows eligible `NavigationAgentState2d` values rather
than constructing and immediately decoding their owned JSON payloads. The
original semantic validator still executes at the same ordered component slot.
This is a narrow, trusted built-in adapter; ordinary component registration does
not opt custom serde implementations into it. Public scenes, snapshots,
checkpoints and authored-document validation still use complete JSON.

Before encoding, the registry requires an explicit payload-read declaration for
every scene validator. Declarations bind the exact installed callbacks, not
public names, and leave metadata and component membership complete. Unknown raw
or context callbacks select the original full projection. Behavior/tree and
sequence admission can invoke arbitrary user callbacks, while generated chunks
can compare complete entity projections; their source/state/orphan components
also select the full path. The feature read vocabulary is independent of plugin
installation order and has a coverage test for all core and feature-owned types.

The navigation eligibility predicate exhaustively visits nested fields and
requires lossless JSON roundtrips and wire-safe numbers. Nonfinite or oversized
values retain the original serializer, numeric check and diagnostic at their
original encoding position. Model registration replacement, JSON-validator
overrides and added asset selectors disable omission. No fallback repeats
serializers or callbacks, and no result survives a mutation or validation call.

Four alternating native release pairs used the unchanged 8/32/64-actor fixture
and benchmark sources, comparing complete per-tick state against the retained
baseline. These are medians of process statistics for ordinary ticks 2–32:

| Actors | Tick median before → after | Tick p95 before → after | Requested bytes/tick before → after |
| --- | ---: | ---: | ---: |
| 8 | 0.6310 → 0.6030 ms | 0.7410 → 0.7027 ms | 1,196,605 → 1,121,614 |
| 32 | 2.2869 → 2.1981 ms | 2.6564 → 2.5440 ms | 4,022,607 → 3,718,424 |
| 64 | 4.5356 → 4.3127 ms | 5.2682 → 5.0127 ms | 7,774,503 → 7,164,784 |

At 64 actors, tick median improved 4.91%, p95 improved 4.85%, requested bytes
fell 7.84% and allocation calls fell 9.99%. Three of four median pairs improved;
the second regressed 3.90%, while all four p95 pairs improved. Smaller workloads
also improved in aggregate but regressed in the second pair. All pairs are
retained, with no selective replacement. Owned builds/proofs were stopped during
timing; unrelated GUI/audio applications remained active. This is local CPU
simulation evidence, not a GPU, browser-frame-rate, retained-memory or general
performance guarantee.

A separate four-pair frozen tick-16 diagnostic measured inclusive world
validation at 1.1934 → 0.9394 ms for 64 actors (21.28% faster), with 2,010,313 →
1,414,194 requested allocation bytes. Complete public-scene encoding retained
exactly 18,147 allocation calls and 1,828,438 requested bytes. Its small timing
variation is not an encoding optimization; only the internal live validation
projection omits payloads. The original model-validation probe likewise remains
a complete JSON validation path.

There is a startup tradeoff: the 64-actor benchmark's factory/build measurement
rose from 22.9029 to 25.5578 ms (about 2.7 ms), including construction of trusted
read declarations. Checkpoint time measured 4.0767 → 3.9558 ms and restore time
8.9291 → 8.9648 ms. Neither is a claimed improvement. Spawn, destruction and
survivor-stage measurements remain in the full report.

See the [acceptance record](../evidence/composition-live-validation-acceptance.json) for
source/binary identities, exact-state and save-continuation verification, callback
and serialization regressions, all timing pairs and storage scope. Raw evidence
and retained executables are under
`test-results/composition-live-validation-20261026/`. Reproduce with the existing
benchmark and [native/Wasm conformance commands](#correctness); no new game or
private build cache is required.


## Complete-world invariant checks — 2026-10-26

The diagnostic now times each actual registered restore validator, as well as the
complete ordered pass. On the frozen 64-actor fixture, the feature aggregate was
the largest callback at 0.7061 ms out of 0.9029 ms. Its empty tween state still
constructed a complete scene even though no target callback consumed it.

Empty tween validation now uses a discard-only component projection after the
existing tween-state and target-registry checks. Nonempty tween validation keeps
its complete scene and target callbacks unchanged. There is no validation cache
or skipped whole-world pass.

When a caller needs only component projection admission and will consume no
scene, `EngineWorld::check_component_projection` uses the same ordered codec
visitor without building document maps or copying metadata. Ordinary/custom
codecs and wire checks still execute once at their original positions; only an
eligible, exact-registration, side-effect-free adapter can omit a payload.
There are no scene consumers in this discard-only pass, so scene callback read
declarations do not constrain it. This helper checks serialization and numeric
transport, not semantic validators, asset references, resources or complete-world
validity. Public scene and save projections remain complete.

Four alternating release pairs used the unchanged full-tick benchmark and
8/32/64-actor fixture. Complete baseline/candidate snapshots and checkpoints
matched. These are medians of process statistics for ordinary ticks 2–32:

| Actors | Tick median before → after | Tick p95 before → after | Requested bytes/tick before → after |
| --- | ---: | ---: | ---: |
| 8 | 0.5810 → 0.5407 ms | 0.6693 → 0.6485 ms | 1,121,614 → 1,019,038 |
| 32 | 2.1324 → 1.9195 ms | 2.5323 → 2.3020 ms | 3,718,424 → 3,364,834 |
| 64 | 4.1653 → 3.7919 ms | 4.8438 → 4.5403 ms | 7,164,464 → 6,478,586 |

At 64 actors, median improved 8.96%, p95 improved 6.27%, requested bytes fell
9.57% and allocation calls fell 11.99%. All four median pairs improved at every
actor count. One eight-actor ordinary-tick p95 pair regressed 9.53%, although
its aggregate improved. The eight-actor survivor-stage p95 rose 1.02%; all other
aggregate stage medians/p95s improved. All pairs are retained without selective replacement.
Owned builds and proofs were stopped during timing; unrelated GUI/audio workloads
remained active. These are local CPU simulation measurements, not GPU/frame-rate,
retained-memory or arbitrary-game performance guarantees.

A separate four-pair diagnostic at frozen tick 16 measured the complete invariant
pass at 0.9029 → 0.6078 ms (32.68% faster), with 2,092,362 → 1,418,724 requested
allocation bytes. The feature aggregate fell from 0.7061 to 0.4079 ms. Other
callbacks remain enabled. Public scene encoding still requests exactly 18,147
allocations and 1,828,438 bytes; its timing variation is not a claimed improvement.
At 64 actors, factory/build startup measured 24.3097 → 24.2454 ms, checkpoint
3.7995 → 3.6103 ms and restore 8.5158 → 8.3418 ms. These secondary measurements
are retained rather than used as acceptance gates.

The [acceptance record](../evidence/composition-invariants-acceptance.json) records ordered
custom-serializer failures, malformed tween state, numeric transport boundaries,
active-tween regressions, complete native/Wasm save continuation, source/binary
identities and storage scope. Raw evidence and retained binaries are under
`test-results/composition-invariants-20261026/`. Use the existing benchmark and
[native/Wasm conformance commands](#correctness) to repeat the checks; this pass
adds no game or private build cache.

For entity-count scaling above 64 actors (500, 2,000, and 4,000 moving
`engine.sprite@1` entities under `ValidationPolicy::Full` vs
`ValidationPolicy::Periodic { every: 300 }` with per-phase timings), see
[Horde-scale moving sprite entities](performance.md#horde-scale-moving-sprite-entities).
