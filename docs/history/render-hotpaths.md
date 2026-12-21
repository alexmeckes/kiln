# Render submission work

The small `render_hotpath_bench` fixture measures renderer CPU submission and
benchmark-thread Rust allocation traffic under ordinary machine load. It does
not create a game, open a window or measure end-to-end game FPS. Use it when
changing material admission or per-view entity projection.

## Reuse contract

The complete current view's material-key set is admitted before encoding draws.
An identical material-key set returns immediately. Exact live keys retain their bindings. A retired key can donate its four uniform
buffers and bind group only to a key with the same program, all texture identities
and texture encodings. Only changed uniform blocks are uploaded. Distinct current
keys never share mutable uniforms, and each view submits before another view can
rewrite recycled buffers. Reordering transparent draws is not an optimization.

The pool exists only during admission; unused slots are dropped, so historical
parameter values cannot grow the cache. The existing 2,048-active-binding limit
remains. Asset invalidation and named-view texture replacement still invalidate
bindings; first use, changed texture resources and camera-driven working-set
changes may allocate. This is not an allocation-free renderer.

Views borrow the entity projection when there are no mesh particles to append.
Mesh-particle views retain the owned combined projection and its validation.
Neither change alters simulation, checkpoint identities, effect geometry or shaders.

`capabilities_json().render_work` exposes cumulative renderer-local counts:
material bind groups created/reused, four uniform buffers per creation, logical
uniform bytes uploaded and entities copied into combined view projections.
These exclude driver memory and do not measure live GPU bytes or RSS.

## Repeatable paired check

Use the same pinned toolchain, source fixture and release profile on both sides.
First add the benchmark and counters to the baseline without either optimization;
retain its patch and source hashes. Build once, copy its executable into the owned
evidence directory, then build and copy the candidate executable. Reuse this
checkout's SDK target; do not copy Cargo caches or create another game project.

```sh
cargo build -p engine_render --features native --example render_hotpath_bench --release --locked -j2
# Save baseline/candidate executable copies at the appropriate source revisions.
python3 scripts/check-render-hotpaths.py --baseline BASELINE_BIN --candidate CANDIDATE_BIN --output NEW_DIRECTORY
```

The runner alternates four pairs (AB/BA/AB/BA), records executable hashes and load
averages, and stops its child on timeout. Do not run our builds or other GPU proofs
concurrently with it. Other applications may remain active. After recording the
results, remove only the two owned executable copies; keep reports and logs.

Each executable renders four workloads at 96×96: 512 mostly culled shapes, 1,024
static CPU particles with 32 materials, animated material parameters, and the same
animated effects through three views. Three warmups precede 24 measured draws per
workload. Every draw is followed by blocking readback **outside** the timed region;
this bounds queued work and provides exact same-backend pixel hashes. Simulation
is prepared once and its complete checkpoint must remain unchanged.

Acceptance requires identical workload metadata, every pixel hash and complete
checkpoint hash, stable target allocations, no warmed material-buffer/binding
creation, no unnecessary view copies, reduced animated uniform upload traffic and
lower median requested allocation bytes in each workload. Seven corrupted-report
controls exercise refusal. Submit median/p95 and paired ratios are diagnostics,
not timing gates. Readback cost, simulation, UI, audio, driver-thread allocations,
GPU execution time and larger-resolution fill rate are outside this measurement.

The existing `runtime_rendering` fixture additionally exercises live sequence
animation for eight visible ticks on native Metal, WebGPU and WebGL, requiring
binding reuse without creation, exact native/Wasm continued scene equality and
same-backend restored pixels. Offscreen continuation may retire unused bindings
and is deliberately not held to a zero-creation requirement.

The subsequent [CPU staging pass](staging-work.md) reuses bounded mesh, sprite and
particle upload arrays across views, with explicit clearing on draw rejection.
