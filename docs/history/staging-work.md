# CPU upload staging reuse

The renderer reuses three CPU upload arrays: mesh instances, sprite instances and
CPU particle billboards. They hold owned GPU upload values, never scene references.
Each view borrows the arrays, uploads its data and submits before the next view.
Every normal success or `Result` error clears all three logical lengths. This does
not promise recovery from a panic, reorder draws or change simulation/save state.

Each array may retain at most **2 MiB of capacity** after a view, for **6 MiB per
renderer**, shared across views. A valid larger draw remains allowed under the
existing rendering limits; its oversized arrays are dropped afterward, including
on rejection. Such workloads can allocate again on every frame. The cap is not a
GPU budget, process-memory limit or a claim that the renderer is allocation-free.

`capabilities_json().cpu_staging` reports arrays in `meshes`, `sprites`,
`billboards` order: retained capacity bytes, current logical lengths, last attempted
view lengths/success, cumulative views that grew each array, and oversized trims.
`growth_views` counts views with increased capacity, not individual allocator calls.
The last attempted view can be a rejected draw or a secondary view; these receipts
are diagnostics rather than persisted simulation state.

## Repeatable check

Use the existing `runtime_rendering` fixture, the pinned toolchain and the same
profile for baseline and candidate. Add its staging fixture and allocation sampling
to the baseline before changing the renderer; retain that patch/source identity.
Reuse the SDK Cargo cache and retain JSON/PNG evidence, not executable copies or
another game's build tree.

```sh
cargo test -p engine_render --features native --test staging_work --locked -j2
cargo build -p engine_render --features native --example runtime_rendering --locked -j2
target/debug/examples/runtime_rendering NEW_NATIVE_DIRECTORY
python3 scripts/check-staging-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json --self-test
```

The four cases use 256 meshes, 128 sprites and 1,024 particles; the same population
through three views; a 1/1/2 population; and an empty scene. Two extra warmups precede
eight draw samples. The caller-thread allocator measures Rust calls/requested bytes
inside drawing only; GPU readback, capability serialization, simulation setup and
other threads are excluded. Acceptance requires exact baseline/candidate native
pixels, full projected scenes and saved pixels, stable warm retained capacity,
cleared lengths and reduced median allocation calls/bytes in populated cases.
The empty case must retain its allocation-call count; requested bytes remain a
diagnostic (this run increased by 24 bytes per draw). Seven corrupted-report controls exercise refusal.

The focused staging test requires zero warm staging allocations across success and
rejection, and releases oversized capacity in every lane on both paths. The native
fixture checks actual weighted-draw rejection cleanup. The browser fixture repeats
warm frames on WebGPU and WebGL, compares complete native/Wasm scene data and upload
populations, and checks exact same-backend save restoration. Its mixed case rejects
a weighted draw after filling all arrays, then requires the original pixels on the
next valid draw. Cross-backend pixels need not be identical.

Run the browser proof with fresh `web/pkg` using the runtime-rendering server and
`scripts/check-runtime-rendering.mjs` described in the [scripts guide](../../scripts/README.md).
Stop the owned server/browser after the proof. Review the [acceptance record](../evidence/staging-work-acceptance.json)
for the measured build. No frame-time or FPS claim follows from allocation counts;
a busy machine is suitable for these structural checks.

[Particle expansion](particle-scratch-work.md) uses a separate scoped 2 MiB cache.
Together with these upload arrays, the two pools retain at most 8 MiB; neither
bound describes total renderer or GPU memory.
