# 2D navigation cache lookup work

The physical XY follower uses bounded derived preparations for grid geometry,
circle clearance and sampled exclusions. Repeated lookups previously serialized
the grid ID, profile and exclusion set into temporary JSON and hashed that tree.
Cache refresh also computed the same key twice for each follower.

The private lookup key now streams a length-prefixed grid ID, normalized finite
profile bits and ordered, fixed-width exclusion coordinates into SHA-256. It
retains the 32-byte digest directly and reuses it within each refresh. It adds no
cache, retained exclusion copy or dependency version; `sha2` is already pinned in
the workspace. Signed zero remains equivalent. Other profile bits and every
excluded coordinate remain significant.

This key is **not** a saved identity. Public source/preparation hashes, route
results, cache invalidation, source comparisons, physics intent and validation
remain unchanged. Cache contents are still omitted from checkpoints; cold restore
reconstructs them from admitted sources. The existing 64-preparation/16-grid and
16,384-total-cell limits remain in force.

## Repeat the checks

```sh
cargo test --locked -j2 -p engine_physics2d --lib navigation2d::cache::tests
cargo test --locked -j2 -p engine_physics2d --test it -- \
  navigation2d:: navigation_dynamic2d:: navigation_crowd2d:: \
  navigation2d_budgeted:: navigation2d_shared:: composition_scaling_fixture::
```

The focused tests compare key equivalence with the previous semantic JSON key,
including adjacent floating-point values, signed zero, differing grid strings
and up to 16,384 exclusions. They also check invalid profiles, warm reuse, source
invalidation, release pruning and exact continuation after cold restoration.
The public navigation tests cover physical clearance, edited policies, sampled
carving, crowd steering and budgeted/shared planning.

For measurements, follow the existing [composition protocol](composition-scaling.md#native-performance):
freeze the baseline release executable before editing runtime code, keep fixture
and benchmark sources identical, and build the candidate with the same profile.
Wait for builds and owned proofs to stop before running four alternating pairs:

```sh
python3 scripts/compare-composition-scaling.py \
  --baseline /absolute/retained-baseline \
  --candidate /absolute/retained-candidate \
  --pairs 4 --output test-results/NEW_NAVIGATION_COMPARISON
node scripts/check-composition-scaling.mjs test-results/NEW_NAVIGATION_PARITY
```

The comparison requires complete state equality, but does not itself assert a
speedup. For this change, acceptance additionally requires fewer requested
allocation bytes and calls for ordinary and survivor ticks at all three actor
counts. Preserve every pair and lifecycle stage. Wall time on a busy machine is
diagnostic; allocation traffic is neither live heap nor game FPS. The native/Wasm
proof compares every complete state and saved continuation, with no device claim.

Keep evidence within the [storage budget](../guides/build-storage.md), reuse the SDK target,
and losslessly archive retained benchmark executables after comparisons finish.

## Recorded comparison — 2026-11-01

Four alternating release pairs used unchanged fixture/benchmark sources. Every
complete per-tick state and final checkpoint matched. Requested allocation bytes
and calls improved in every ordinary/survivor stage of every pair, at all sizes.

| Actors | Ordinary-tick requested bytes before → after | Change | Tick median before → after | Tick p95 before → after |
| --- | ---: | ---: | ---: | ---: |
| 8 | 977,161 → 936,993 | -4.11% | 1.2895 → 1.2842 ms | 1.8958 → 1.7579 ms |
| 32 | 3,174,109 → 3,012,901 | -5.08% | 4.1099 → 3.9815 ms | 5.1630 → 5.1350 ms |
| 64 | 6,089,397 → 5,767,661 | -5.28% | 7.9084 → 7.4088 ms | 10.0393 → 9.0472 ms |

The separately profiled `navigation2d.follow` mean fell 17.85%, 18.14% and 15.05%
at 8/32/64 actors. Ordinary-tick allocation calls fell 3.31–4.20%. Survivor-stage
requested bytes fell 3.25–5.06%, but timing was mixed: eight-actor survivor median
rose 1.97%, 32-actor survivor p95 rose 2.00%, and 64-actor survivor median rose
0.07%. These observations do not establish a general FPS or latency guarantee.
World validation remains the largest measured phase in this fixture.

Verification includes 59 targeted Rust tests, exact native/Wasm comparison at
216 composition boundaries and 660 restored continuation ticks, and the broader
2D physics conformance fixture. Fresh CLI/production Wasm preserve the public
schema and prior arena/physics save continuation. Native/Wasm Clippy, formatting,
architecture and documentation checks pass. Seven completed test executables
(696 MiB) were pruned; the current CLI and reusable dependencies were retained.

The [acceptance record](../evidence/navigation-cache-work-acceptance.json) retains all lifecycle
stages, per-process statistics, source identities and validation/storage results.
Raw evidence is under `test-results/navigation-cache-work-20261101/`; the retained
executables are losslessly archived as `baseline.gz` and `candidate.gz`.
Decompress them and restore executable permissions before a repeat comparison.
