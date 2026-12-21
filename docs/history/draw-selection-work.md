# Borrowed draw-list selection

Before this change, per-view mesh selection cloned every active render entity into
an intermediate list, including ordinary shapes, sprites and emitters without
mesh LOD. Attribution in the existing mixed fixture found 2,351 allocation calls
and 3,836,703 requested bytes in selection alone, out of 3,962 calls / 4,872,613
bytes for the entire draw. It was the largest measured stage by both measures.

The renderer now borrows unchanged projections and owns replacements only for
active mesh-LOD entities. Iteration preserves authored order and the existing
resident-level selection/fade algorithm. Replacement entities stay alive through
draw encoding, so material and entity references remain valid. All selection
storage is view-local and drops on success or error; there is no persistent cache,
new retention cap, scene identity, shader or save-format change. Invalid or missing
LOD fallback still uses the existing selection path. LOD scenes may still allocate.

## Allocation attribution

The opt-in `engine_render/allocation-tracing` feature adds caller-thread stage
counters. It is disabled by default, including in browser/desktop/mobile players.
The library installs no global allocator. The `runtime_rendering` example's
allocator forwards allocation sizes to the probe when this feature is enabled.
Counters use constant-initialized TLS and fixed arrays; they allocate nothing.

Stage order is defined by `allocation_probe::STAGES`: effects/sprites, mesh
selection, mesh grouping, batch assembly, transparent ordering, then materials and
submission. Counts include all Rust allocation/reallocation requests on that thread
inside each region; they are not live-memory, GPU-memory or timing measurements.
Preparation outside those regions remains in whole-draw totals. Readback,
serialization and simulation setup occur outside each measured sample. Some
stage labels cover several operations; this is bounded fixture attribution, not a
general engine profiler. `Scope` restores attribution on normal and error returns.

## Repeatable verification

Use the same pinned toolchain/profile and fixture on both sides. First apply only
the feature/counter/fixture instrumentation to the baseline and retain that patch,
source hashes and reports. Then apply the borrowing change in the same checkout.
Reuse the SDK target and remove completed executables after recording results.

```sh
cargo build -p engine_render --features native,allocation-tracing --example runtime_rendering --locked -j2
target/debug/examples/runtime_rendering NEW_DIRECTORY
python3 scripts/check-draw-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json --self-test
cargo test -p engine_render --features native --test draw_selection --locked -j2
```

The comparison requires all native pixels, complete projected scenes and saved
pixels to remain exact. Each of four existing staging cases supplies eight warm
samples: mixed, three views, small and empty. Selection must allocate zero in
these scenes, whole-draw calls and bytes must decrease, upload populations must
match, and warmed staging must stay cleared/stable. Six corrupted-report controls
exercise refusal. The focused test verifies zero allocation and original pointer
identity for unchanged entities, replacement order/fade bits and subsequent views.
Its actual Metal check mixes ordinary and LOD owners, tests missing-detail fallback,
two-level complementary fades and a return to ordinary rendering, while retaining
pixels and the source checkpoint.

Run the existing runtime-rendering fixture on fresh Wasm through WebGPU and WebGL
as described in the [scripts guide](../../scripts/README.md). It checks complete
native/Wasm scene data, saved pixels and rejected-draw recovery. The existing
`mesh-lod.html` fixture additionally covers delayed background loading, fallback,
transition coverage, picking and eviction on both backends. Its immutable GLB
inputs can be reused from the [mesh-detail proof](../reference/mesh-lod.md); record their hash
rather than claiming a new simplification or physics proof.

The [recorded acceptance](../evidence/draw-selection-work-acceptance.json) identifies this run.
Allocation reduction does not establish frame time or game FPS. No new game,
private build cache or platform host was added.
