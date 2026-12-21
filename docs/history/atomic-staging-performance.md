# Atomic batch staging measurements

Small atomic edits still validate and stage a complete scene. This benchmark
measures where that time goes before changing the publication contract.

```sh
python3 scripts/check-atomic-staging.py --output test-results/NEW_DIRECTORY
```

The helper builds the native release core test executable in the shared SDK
`target`, then runs an explicitly ignored benchmark. The parent output directory
must exist; the final directory must be new. It requires 12 GiB free and limits
Cargo to two jobs. It creates no game, private target or shipping profiler.

For a change comparison, preserve just the baseline benchmark executable before
editing production code, then pass `--baseline-executable PATH`. The helper
builds the candidate and alternates baseline/candidate order across three runs.
`--candidate-executable PATH` skips compilation for an already built candidate;
the caller is responsible for its freshness. Use identical benchmark source on
both sides and stop competing builds during timing. Remove the owned baseline
copy after retaining its hash and reports; retain the shared dependency cache.

Each run measures 1, 8 and 32 scalar replacements in scenes of 32, 256, 1,024 and
4,096 entities. Every entity has a Transform and a scalar component; hierarchies
use shallow groups of eight. Whole-entity and typed-component batches use the
same catalog, seed and initial checkpoint with change tracking enabled. Each cell
has two warmup pairs, then three alternating-order trials of two measured pairs.

The report separates capture, actual queue admission and a complete engine step.
Test-only spans attribute scene encoding, model validation, reference checks,
world/default-resource setup, entity decoding, hierarchy setup and publication.
Parent spans include child spans: do not add them together. Allocation counts
include successful reallocations and requested bytes, not peak or resident memory.
The instrumentation has overhead and is identical on both sides.

Every measured pair compares complete final checkpoints and the full expected
scene. The first pair in each cell also restores a pending save, compares the
first resumed boundary and three subsequent ticks. The helper requires matching
checkpoint hashes across all builds and runs. Summaries are medians of trial
means. `python3 scripts/check-atomic-staging-report.py` exercises malformed-report
negative controls and trial-aggregation checks without compiling. Invalid reports
name the failing sample, stage or field; these checks also run under `python3 -O`.
A passing report establishes valid, equivalent samples; it does not automatically
assert a speedup or establish game frame rates.

## Validation allocation reduction

The first profile identified full-scene model validation as the largest admission
cost, ahead of component decoding and scene encoding. Validation now formats
canonical UUIDs into a stack buffer, reuses the entity/label/parent diagnostic
path buffer, and avoids allocating a hierarchy chain for parentless entities.
All validators, deserializers and ordered diagnostics still run. Parented
hierarchy traversal, complete staging and publication remain unchanged.

Differential model tests compare the new validation against the preserved
old loop, including callback/decode order, malformed UUIDs and escaped paths,
missing references, cycles and admission limits. Existing lifecycle, atomic
conflict, journal/query and native/Wasm save-continuation fixtures cover the
runtime publication path.

### Recorded result — October 22, 2026

Three rotated before/after runs produced 216 measured pairs per executable.
All complete checkpoint hashes matched. For typed-component batches:

| Entities | Edits | Admission, before → after (ms) | Complete step, before → after (ms) |
|---|---:|---:|---:|
| 32 | 1 | 0.088 → 0.081 | 0.166 → 0.154 |
| 256 | 1 | 0.547 → 0.501 | 1.074 → 0.958 |
| 1,024 | 1 | 2.243 → 2.008 | 4.408 → 3.896 |
| 4,096 | 1 | 10.041 → 9.301 | 19.889 → 18.132 |
| 4,096 | 8 | 10.019 → 9.084 | 20.273 → 18.258 |
| 4,096 | 32 | 10.355 → 9.382 | 20.255 → 18.403 |

At 4,096 entities and one edit, model validation fell from 5.084 to 4.252 ms;
its allocation calls fell from 44,218 to 12,476 (72%). Complete admission
allocations fell from 122,890 to 91,148 (26%). The complete step fell from
19.889 to 18.132 ms (9%). Allocation reductions occurred throughout the matrix.
Small-scene timings were noisier: the 32-entity/eight-edit cell slowed from
0.115 to 0.121 ms for admission. These are development-host CPU fixture timings
with test instrumentation, not an assertion that every workload improves.

Recorded measurements and source-bound validation are in
[evidence/atomic-staging-acceptance.json](../evidence/atomic-staging-acceptance.json).

The remaining whole-scene encoding/decoding costs are explicit. Skipping untouched
components would change custom deserialization, hooks and required-component
insertion behavior; this optimization does not introduce that shortcut.
