# Runtime hashing and sprite validation

This CPU pass uses the existing composition fixture: 8/32/64 actors running
navigation, sprite animation, timers, destruction and checkpoint restoration.
It adds no game, device path, persistent cache or weaker validation mode.

## What changes

`canonical_hash` keeps the semantic JSON v1 digest format. It completes
serialization before numeric admission and normalizes signed zero only in
the digest. It records byte ranges for map entries. Ordered entries need
no sorting. A unique final entry out of order can rotate into place.
Other maps use a stable sort and a reusable scratch buffer within the call.
Duplicate keys retain serde_json's final value, including its numeric error
status. This works with `serde_json/preserve_order` and leaves the caller's
values unchanged. Serialization errors retain their precedence.

## Replay digests

Use `engine.state_hash()?` for exact replay comparisons. It visits the same
registered components in the same order as `engine.snapshot()?`. It writes
sorted entity IDs, labels and parents directly, buffers one component map
at a time and checks resources in key order. Scratch storage lasts one call.
The largest component and resource can still be substantial. Use the
[single-value reads](../guides/game-verification.md#reading-one-live-component) when
the controller only needs one value.

Transform, shape, body, sprite and rig registrations opt in to hashing eligible
typed values. The [registration contract](../architecture/engine-contracts.md#core-state-input-and-data)
requires the same canonical bytes as the checked JSON encoder. An ineligible
value or changed binding takes the ordinary checked path. If a dependency
changes how serde_json encodes `f32`, the engine retains that JSON path.
Snapshots still materialize the entire scene independently. Check them
against the digest whenever the scene fields or encoders change.

Sprite animation definitions opt into the existing trusted runtime validation
adapter. A pure eligibility predicate checks every floating-point field for finite,
JavaScript-safe values; derived serde preserves the remaining strings, booleans
and integer fields. Nested structs are exhaustively destructured so added fields
require another audit. Eligibility is not semantic validity: missing frames,
invalid clips, capacity and source/clock mismatches still reach their original
validators.

In a discard-only component projection, an eligible definition needs no temporary
JSON payload. This removes work from empty-tween invariant checks. Ordinary model
validation still needs sprite definitions for its scene consumers. Public scenes,
snapshots and checkpoints remain complete. Invalid numeric values fall back to
the original ordered codec and wire checks. Registration overrides or added asset
selectors retain the core adapter's conservative fallback rules. There is no
cached validation result across calls or mutations.

## Repeatable checks

Run focused correctness checks first:

```sh
cargo test --locked -j2 -p engine_core --test canonical_hash --test scene_projection
cargo test --locked -j2 -p engine_core --test canonical_hash --test scene_projection --features serde_json/preserve_order
cargo test --locked -j2 -p engine_features --lib sprite_animation::live_validation
cargo test --locked -j2 -p engine_features --test it -- sprite_animation:: runtime_tweens::
```

The hash test compares against a frozen implementation of the old encoding,
including nested/reversed maps, Unicode, random numeric bits, transport limits,
signed zero, duplicate keys, numeric keys and failing custom serializers.

```sh
cargo build --release --locked -j2 -p engine_core --example canonical_hash_bench
target/release/examples/canonical_hash_bench > NEW_REPORT.json
target/release/examples/canonical_hash_bench --scene-digest
cargo run --locked -j2 -p engine_features --example animation_validation_allocations -- --rig-digest
```

The default benchmark alternates baseline and candidate order for eight
pairs. Elapsed and allocation samples are separate. It checks exact digests,
no allocation regression for empty and scalar controls, and reduced requested
bytes for nonempty object cases. Keep the test oracle's sorting allocation
to preserve the baseline. Timing is diagnostic.

The two extra modes isolate `state_hash()` after warmup. Each compares the
measured digest with an independently materialized snapshot. The 256-actor
check includes an edit with the tick held fixed and one subsequent step.
It rejects a return to allocating per actor or buffering the entire scene.
The rig check uses the existing 17,300 animation keys from Signal Run with
their joint hierarchy. It rejects a return to allocating per key. Neither
mode needs a game build or a running player.

Use the existing [composition attribution and alternating full-tick comparison](composition-scaling.md#native-performance)
for whole-runtime effects. Freeze the baseline executable before editing runtime
code, keep fixture/benchmark sources identical, and wait for owned builds and
other proofs to stop before timing. Preserve every pair and lifecycle stage, even
when a timing moves in the wrong direction. Check complete per-tick state equality.

```sh
node scripts/check-composition-scaling.mjs NEW_DIRECTORY
```

This compares complete native/Wasm states and every restored continuation after
five save boundaries. Reuse the SDK target and keep evidence within the
[storage budget](../guides/build-storage.md). Requested allocation bytes measure traffic,
not retained heap, RSS, GPU work or game FPS.

## Replay allocation results — 2026-12-12

On arm64 macOS, the same native debug probes measured one warmed
`state_hash()` call before and after streaming scene data into the digest.
The counters include reallocations. Requested bytes accumulate over the call.

| State at tick zero | Allocation calls before → after | Requested bytes before → after |
| --- | ---: | ---: |
| 256 actors | 6,483 → 23 | 1,843,723 → 5,636 |
| 24 entities with 17,300 animation keys | 71,324 → 389 | 22,241,253 → 4,245,743 |

The 256-actor counts were unchanged after a same-tick edit and one step.
The rig reached 392 calls at ticks two and three. Every digest matched the
earlier engine and the full-snapshot reference. The rig still encodes the
complete clip data on every call. For elapsed times and the Signal Run
replay procedure, see [timing replay digests](performance.md#timing-replay-digests).

## Recorded result — 2026-11-01

Four alternating release pairs used unchanged fixture and benchmark sources. All
complete tick/checkpoint states matched. Ordinary-tick allocation traffic improved
at every size; survivor stages also passed both allocation gates.

| Actors | Requested bytes/tick before → after | Change | Tick median before → after | Tick p95 before → after |
| --- | ---: | ---: | ---: | ---: |
| 8 | 1,059,904 → 977,161 | -7.81% | 0.6833 → 0.6979 ms | 0.7695 → 0.8948 ms |
| 32 | 3,479,924 → 3,173,837 | -8.80% | 2.3348 → 2.2802 ms | 2.7003 → 2.7576 ms |
| 64 | 6,692,636 → 6,089,077 | -9.02% | 4.6195 → 4.5012 ms | 5.6454 → 5.7156 ms |

The eight-actor median rose 2.14% and p95 rose 16.28%; 32/64-actor medians
improved while their p95 values rose 2.12%/1.24%. These mixed busy-host timings
do not establish a latency or FPS improvement. Allocation/work reduction and exact
state equivalence were the declared gates; all pairs and stages are retained.

A separate four-pair attribution measured the 64-actor invariant pass at
1,435,194 → 1,052,570 requested bytes (26.66% less), with 13,334 → 10,438 calls
(21.72% less). Its local median was 0.6526 → 0.5476 ms. Public scene encoding
remained exactly 18,147 calls / 1,828,438 requested bytes.

The nested-object hash control fell from 1,128,000 → 806,464 requested bytes
(28.50%) and 8,642 → 6,338 calls across all eight pairs. Empty/scalar controls
remained one call / 64 bytes. Digest outputs match the frozen old encoder.

Correctness includes 117 test executions across default and alternate map-order
configurations, exact native/Wasm states at 216 boundaries plus 660 restored
continuation ticks, matching CLI/production Wasm builds, Clippy and formatting.
The broader feature test also found five missing owned payload-read declarations;
the conservative list and its complete-coverage test now include them.

World validation and navigation following remain the largest profiled phases in
this fixture. Their costs, and allocation traffic outside the optimized paths,
remain follow-up candidates rather than claimed fixes.

The [source-pinned acceptance record](../evidence/runtime-validation-work-acceptance.json)
contains every lifecycle-stage aggregate, binary/source identities and cleanup
receipts. Raw reports and complete states are retained under
`test-results/runtime-performance-20261101/`. Baseline executables are losslessly
archived as `.gz`; decompress them and restore executable permissions before a
rerun. Six completed debug test binaries and only the superseded trial’s generated
Wasm bindings were removed; shared dependencies, the CLI and final proof remain.

## Workshop UI layout projection

A full-validation profile of the 61-entity Workshop scene attributed 58–59% of
tick time to world validation and 18–19% to restore validation across idle and
completion scenarios. The largest restore callback included the empty tween
projection check. Its most expensive measured component to encode was
`engine.ui_layout@1`, present on 21 entities.

UI layout now uses the existing live-validation adapter for derived-serde
layouts whose floating-point fields all fit within ±32,768. This conservative
bound covers the common CSS-pixel layout. Larger valid fill weights use the
ordinary codec. Full scene exports and checkpoints still encode the layout.
During world validation, callbacks that read layout values still receive their
payloads. An opaque callback or an active blocker still requires complete
projection. The registry queries live membership only for eligible payloads
and blockers that could affect the result.

At tick 16, four warmup operations preceded each set of 25 native dev timing
samples. Allocation counters ran separately on the same frozen state. A save
at tick 16 had to reproduce the complete tick-46 checkpoint.

| Operation | Allocation calls before → after | Requested bytes before → after |
| --- | ---: | ---: |
| Component projection check, full or focused | 2,778 → 2,067 | 328,924 → 250,987 |
| World validation, full features | 5,286 → 5,279 | 698,898 → 697,266 |
| World validation, focused features | 5,055 → 5,055 | 681,938 → 681,938 |

The component projection row measures the check in isolation. The same work
also contributes to the empty tween restore callback. The table measures
allocator traffic on the existing Workshop fixture.
