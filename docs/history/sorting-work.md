# Stable draw sorting work

Sprites and XY particles share one painter order. Transparent meshes, billboard
particles, decals and trails share their existing depth/identity order. Both
comparators still use the same fields and floating-point `total_cmp`; equal keys
retain their incoming order. Material batching must never change that order.

Draw preparation now extracts visible sprites in source order, appends XY
particles, and sorts the complete list once. The removed sprite-only sort was
stable too, so removing it cannot change the relative order within an equal-key
group. Picking still obtains a sorted complete sprite projection.

Before sorting either list, `renderer_sort::stable_by` checks adjacent records.
Already ordered streams require exactly `length - 1` comparisons (zero for an
empty stream), no temporary allocation and no record movement. Unordered streams
use the standard library's adaptive stable sort. This adds no retained cache,
borrowed scene storage, save state or public authoring contract. Unordered sorting
can still allocate, and the preliminary scan can add comparisons on other inputs.
This is not a universal CPU-time improvement claim.

## Verification

The focused `sorting_work` test compares against standard stable sorting for every
three-key sequence through length eight, longer sorted/reversed/interleaved/run
patterns, floating-point ties, signed zero and NaNs. It verifies equal-key order
across appended sprite/particle streams, zero-allocation ordered streams, and
reduced work on a representative overlapping sprite population.

The existing native/browser renderer fixture includes overlapping alpha sprites
with shuffled layers and both XY/billboard emitters at equal depths, in single and
three-view variants. Together with mixed, small and empty cases, these verify
changing populations, exact saved/restored pixels and rejection recovery. No new
game or independent build cache is involved.

```sh
cargo test -p engine_render --features native,allocation-tracing --test sorting_work --locked -j2
cargo test -p engine_render --features native --test sorting_work --locked -j2
cargo build -p engine_render --features native,allocation-tracing --example runtime_rendering --locked -j2
target/debug/examples/runtime_rendering NEW_NATIVE_DIRECTORY
python3 scripts/check-sorting-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json --self-test
```

Build the baseline with the same fixture and opt-in counters, retaining its
instrumentation-only patch and source hashes. Reuse the SDK target. Run the real
WebGPU/WebGL route from the [scripts guide](../../scripts/README.md) against fresh
production Wasm, preserving a same-backend baseline for pixel comparisons. Pass
`--baseline-browser BASELINE_BROWSER_DIR --candidate-browser CANDIDATE_BROWSER_DIR`
to the comparator to include both backend reports, pixel hashes, catalog matches
and saved restoration. With `--self-test`, each backend also rejects three
corrupted browser reports.

`allocation_probe::sorting_counts()` reports two triples (sprite, transparent):
sort invocations, input items and comparator calls. These include the ordered
check and any fallback sort; an invocation does not imply records were moved.
Preparation allocation counters remain subsets of the existing draw-stage totals.
Production players omit tracing. The comparator requires fewer sprite invocations,
no sorting allocations in the ordered fixture cases, reduced populated-frame
allocation traffic, no comparison increase in these six fixture cases, exact
native pixels/state/diagnostics, and saved restoration. Ten corrupted-report
controls check that missing work and mismatches fail.

See the [source-pinned acceptance](../evidence/sorting-work-acceptance.json). Allocation and
comparison counts do not establish FPS, frame time or total memory. Keep logs,
fixtures, captures and saves; remove only completed proof executables after the
usual idle/open-file checks.
