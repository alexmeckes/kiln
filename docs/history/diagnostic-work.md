# Deferred environment diagnostic JSON

The environment-lighting draw report previously constructed a JSON object for every
visible mesh during grouping. In the mixed fixture, this block accounted for
1,280 of 1,288 grouping allocations (177,408 requested bytes). The renderer now
captures typed records and serializes them only when `capabilities_json()` is read.
Each record owns its entity ID and optional environment/lightmap IDs, so readers
never borrow expired scene data. This removes object/map/key construction from the
draw loop; it does not eliminate owned-string copies or JSON costs for readers.

The public report is unchanged: `environment_lighting.draws` preserves order,
`entity`, `environment` and `lightmap`, including explicit nulls and empty strings.
Repeated reads are stable and do not consume records. Records reset at the same
point in each view as before. Rejections before that point retain the previous
report; later rejections retain the partial current report. The optimization does
not change which view or failed attempt is observable.

Strings from the prior view are dropped at reset. A backing array larger than
**2 MiB** is also released then. This bounds retained empty capacity; it is not a
limit on a live report, its strings or reader-side JSON allocation. A larger valid
current report stays complete until the next view reaches reset. The existing
instance admission limits remain in force; no diagnostics are truncated to make a
budget pass. Mesh-LOD and terrain diagnostic representations are outside this pass.

## Measure and verify

Use the existing runtime-rendering fixture, SDK target and pinned toolchain. Apply
only the nested allocation counter and fixture report fields to the baseline;
retain that patch and source hashes before applying the typed-record change.

```sh
cargo build -p engine_render --features native,allocation-tracing --example runtime_rendering --locked -j2
target/debug/examples/runtime_rendering NEW_DIRECTORY
python3 scripts/check-diagnostic-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json --self-test
cargo test -p engine_render --features native --test diagnostic_work --locked -j2
```

Eight warmed samples per existing mixed/three-view/small/empty case measure
caller-thread Rust allocation calls and requested bytes. The nested
`environment_diagnostics` counters are a subset of `mesh_grouping`; never add them
to stage totals. Production builds omit the opt-in allocation probe. GPU readback,
report serialization and simulation setup remain outside each draw sample.

The comparator requires all native pixel hashes, saved pixels, complete projected
scenes and environment reports to match. Populated cases must reduce whole-draw and
nested diagnostic calls/bytes. Empty draws retain their call count and emit no
receipt work; their requested bytes remain diagnostic. Seven corrupted-report
controls exercise refusal. Focused tests compare legacy JSON with all optional-ID
combinations, confirm owned lifetimes and repeated reads, test clear/partial/recovery
semantics, measure capture allocations and verify oversized-array release.

Fresh native/Wasm builds and the existing browser fixture check complete environment
reports across Metal, WebGPU and WebGL, plus scene equality, same-backend saved
pixels and rejected-draw recovery. Repeat the runtime-rendering browser route in
the [scripts guide](../../scripts/README.md). Native weighted-overflow rejection also
checks report preservation. These checks do not certify new platform hosts or FPS.

See the [source-pinned acceptance](../evidence/diagnostic-work-acceptance.json) for measured
results and cleanup. Retain fixture sources, JSON, images and logs; remove only
completed proof executables after checking for active users. No new game or private
build cache is needed.
