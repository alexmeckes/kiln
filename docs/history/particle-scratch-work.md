# Scoped particle expansion scratch

Allocation attribution separated sprite extraction, particle expansion, sprite
sorting and transparent sorting in the existing renderer fixture. In its mixed
case, particle expansion requested 474,208 bytes in nine allocation calls per
view, versus 28,672 bytes for sprite extraction and 106,496 bytes across the two
sorting steps. The measured particle cost was repeated growth of the billboard
record array.

The renderer now lends that array to each view through a scoped lease. Its records
may borrow particle IDs, textures and surfaces while the view is alive. Dropping
the lease on success or `Result` rejection clears every live record before storage
returns to the renderer. Changed particle counts, empty views and subsequent
scenes therefore cannot read previous membership. XY particle arrays remain
view-local, and sorting/validation/math/order are unchanged. Decals appended to
the billboard array share its lifetime and retention rules.

The pool retains at most **2 MiB of empty array capacity per renderer**, shared
across sequential views. A larger valid view remains allowed under the existing
geometry budgets; its array is released after that view, including on error.
This is additional to the existing 6 MiB upload-staging cap: these two caches can
retain at most 8 MiB together. It is not a process-memory or GPU-memory limit.
The mixed fixture retains 237,568 bytes (232 KiB), even after returning to a smaller
or empty scene. No live scene references remain in the retained allocation.

## Safe lifetime boundary

`renderer_empty_vec::clear_as` drops all values before collecting an empty iterator
into a vector with the destination lifetime. It uses safe Rust, with no transmute,
raw-memory access or lifetime extension. The standard library's layout-compatible
in-place collection retains the allocation on the pinned Rust toolchain. A future
fallback allocation would affect performance, not safety; a focused allocation
check fails if reuse is lost. The pool's stored `'static` element type contains
no live values between leases. Rust still checks all references while leased.

`capabilities_json().cpu_particle_scratch` exposes empty length, retained bytes,
the cap, cumulative views that grew capacity, oversized trims and the last leased
billboard count (including appended decals). An error before leasing leaves that
last lease receipt unchanged. These are renderer diagnostics, never save state.

## Repeatable verification

Use the same pinned toolchain/profile and allocation-instrumented fixture for both
sides. Apply only the preparation counters/fixture fields to the baseline first,
and retain its patch and source hashes. Reuse the SDK Cargo target.

```sh
cargo build -p engine_render --features native,allocation-tracing --example runtime_rendering --locked -j2
target/debug/examples/runtime_rendering NEW_DIRECTORY
python3 scripts/check-particle-work.py BASELINE/native.json CANDIDATE/native.json NEW_REPORT.json --self-test
cargo test -p engine_render --features native --test particle_work --locked -j2
cargo test -p engine_render --features native --lib particle_scratch --locked -j2
```

`allocation_probe::PREPARATION_STAGES` defines four exclusive preparation subsets.
The counters already belong to the broader draw-stage totals; do not add them
again. Production players omit the opt-in tracing feature. Eight warm samples of
mixed, three-view, small and empty scenes measure caller-thread Rust allocations,
excluding readback, simulation and report serialization. The comparator requires
zero warm billboard-expansion allocation, reduced populated-frame calls/bytes,
stable cleared/bounded scratch, matching upload populations, exact native pixels,
projected scenes, environment reports and saved pixels. Empty draws retain their
allocation-call count; seven corrupted-report controls exercise refusal.

Focused tests require zero allocation when clearing/rebinding the same storage,
correct reuse after source destruction and success/error returns, and release of
oversized capacity on rejection. The shared real WebGPU/WebGL fixture verifies
warm capacity, native/Wasm billboard counts, changing populations, exact restored
pixels and recovery after a weighted draw rejected with populated scratch. The
native fixture checks rejection cleanup too. Repeat that browser route using the
[runtime-rendering instructions](../../scripts/README.md).

See the [source-pinned acceptance](../evidence/particle-scratch-work-acceptance.json). These
allocation reductions do not establish frame time or FPS. No new game, private
build cache or platform host is involved; keep reports/images/source and retire
only completed proof executables after idle checks.
