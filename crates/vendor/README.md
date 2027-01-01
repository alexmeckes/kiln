# Pinned upstream dependencies

The physics directories below contain upstream Apache-2.0 source, not engine-authored code:

- Rapier 3D 0.36.0: https://github.com/dimforge/rapier
- Parry 3D 0.31.1: https://github.com/dimforge/parry
- Rapier 2D 0.36.0: https://github.com/dimforge/rapier (see [2D provenance and signed-slope fix](rapier2d-0.36.0/ENGINE-PATCH.md))

Source was copied from the exact crates.io packages. Each directory retains its
upstream README, original manifest, Cargo VCS provenance and Apache-2.0 LICENSE.
Upstream tests, examples, benches and their manifest entries/dev dependencies are
omitted. Runtime patches include the angle and 2D signed-slope corrections, the hull face feature selection (EI-060), the deferred BVH wait and the diagnostic joint-load observation below. Rust source is also
normalized with the repository's pinned Rust 1.98.1 formatter; those formatting
changes do not alter behavior. Rapier's manifest
points directly to the adjacent Parry package; engine_physics points directly to
Rapier. This works in independent game workspaces without consumer patch tables.
Both packages are excluded from the SDK workspace's test/Clippy members. They live
beside engine-owned crates because Cargo automatically includes path dependencies
nested inside explicit workspace members, even when listed in `exclude`.
`cargo fmt --all` intentionally includes these local dependencies and verifies the
same normalized formatting as engine source.

## Reproducing an update

1. Fetch the exact crates.io archives and verify their SHA-256 checksums below.
   Retain the licenses, upstream README, original manifests and Cargo VCS metadata.
2. Copy runtime sources into the versioned sibling directories here. Remove the
   upstream test/example/bench files and corresponding normalized-manifest targets
   and dev-dependencies; do not modify runtime algorithms during that cleanup.
3. Point Rapier's Parry dependency to the adjacent package and engine_physics to
   Rapier. Retain `serde-serialize` and `enhanced-determinism`, and reapply the narrow
   angle patches below if the new upstream version still needs them.
4. Run `cargo fmt --all` using the root `rust-toolchain.toml`, then verify
   `cargo fmt --all -- --check`. Compare semantic changes against the upstream
   sources separately from this reproducible formatting-only normalization.
5. Refresh the SDK and independent-game lockfiles without upgrading unrelated
   dependencies. Run the native physics tests and the complete native/Wasm mesh
   checkpoint/contact/save regression before updating provenance and checksums.

## Deterministic angle patch

`parry3d-0.31.1/src/math/vector_ext.rs`, `VectorExt::angle` explicitly calls
`simba::scalar::ComplexField::acos` when `enhanced-determinism` is enabled.
Upstream calls the inherent `f32::acos` under `std`, bypassing Simba's `libm_force`
feature. Rapier's serialization enables `std`, so upstream computes triangle-mesh
angle-weighted vertex pseudo normals differently on native and Wasm (six bytes
differ in the included wedge regression before tick 1).

Simba 0.10.2's `libm_force` implementation delegates this call to `libm::acosf`.
This patch preserves the formula, collision triangles, two-sided internal-edge
constraints and every serialized field; it does not quantize state or remove data
from equality comparisons. A backend version change rejects older checkpoints.
Remove this fork when an upstream release fixes deterministic `VectorExt::angle`.

Regression: `examples/physics-mesh.scene.json` and
`scripts/check-physics-conformance.mjs` compare complete native/Wasm snapshots and
backend checkpoints at tick 0 and after mesh contact, plus save continuation.

## Deterministic joint-limit patch

`rapier3d-0.36.0/src/dynamics/solver/joint_constraint/joint_constraint_helper.rs`,
`AngularLimitParams::new` explicitly calls `simba::scalar::ComplexField::sin_cos`
under `enhanced-determinism`. As with the mesh-angle case, the inherent `f32`
method under `std` bypasses `libm_force`. This changes the angular limit row's
recentered coordinate and can change solver impulses and checkpoint bytes.

An optimized native probe for the exact `f32` input `0x3f115ca7` (approximately
`0.56782`) produced cosine bits `0x3f57d3c9` from the platform function and
`0x3f57d3ca` from Simba's pinned libm path. In 3D, joint limits `[0, 2.27128]`
exercise this half-center angle. Removing only this patch from the native build
changes the conformance fixture's backend checkpoint at tick 1; the patched
native/Wasm pair agrees exactly. The formula, allowed limits and serialization
remain unchanged; no quantization or relaxed comparison is introduced. The
fixture starts just outside its asymmetric limit with a velocity motor pressing
against the stop, so it exercises an active solver constraint.
Remove the patch when an upstream release routes this call through deterministic
math and passes the complete joint checkpoint regression.

The Rapier2D fork now applies the same correction for its admitted impulse joints.
The 2D row uses the full center angle, so its asymmetric regression uses limits
`[0, 1.13564]` to exercise the same approximately `0.56782` trigonometric input.
See the [2D provenance note](rapier2d-0.36.0/ENGINE-PATCH.md) and the shared
`engine_physics2d/examples/support/mechanisms.rs` checkpoint workload.

## Hull face feature patch (EI-060)

`parry3d-0.31.1/src/shape/convex_polyhedron.rs`,
`impl PolygonalFeatureMap for ConvexPolyhedron`, `local_support_feature`. A
`PolygonalFeature` holds at most four vertices. Upstream copies the first four
vertices of the selected face in face order, so a face with more than four vertices
(a coin's eight-vertex base) contributes a contact polygon that covers one side of
the face and misses its centre. Face-face clipping then produces contact points
under half of the coin. Boxes, heightfields and unflagged triangle meshes hide this
because `contact_manifold_pfm_pfm` keeps one extra GJK/EPA point. On a triangle mesh
with `FIX_INTERNAL_EDGES` that point is dropped (the pseudo-normal snap makes the
normal differ from the GJK direction in its last bits), so the unsupported half of a
thin hull tips into a triangle, its contact normal turns downward and the two-sided
mirror pushes the hull through the mesh. Measured on the engine's ring-floor probe,
10-30% of resting 0.04 m coins sank, and one-sided meshes, contact skin, solver
iterations and collider flags did not remove the failure.

The patched selection takes `min(n, 4)` vertices. For `n > 4` the vertex in slot `i`
is the face-local vertex `floor(i * n / 4)`, in face order; for `n <= 4` the indices,
vertex ids and edge ids are exactly the upstream ones. It uses `u32` index arithmetic
only: no floating-point operation, no new field and no change to the serialized shape,
so native and Wasm results stay bit-identical and checkpoints keep their layout. The
four vertices of a face and their feature ids are the same every tick, which keeps
contact warm starting stable. A regular face then yields a polygon that contains its
centre; the exact maximum-area quadrilateral costs O(n^2) per contact and would need
a cache inside the shape, so it is not used. An edge id belongs to the edge leaving
its vertex in the face; between two chosen vertices it names the chord's first edge,
which is stable for a given face and only used to match contacts between ticks.

Regression: `engine_physics/tests/hull_trimesh_contacts.rs` (the selected vertices,
128 coins resting on a two-sided mesh and 64 coins tumbling off a mound), and
`examples/physics-coins.scene.json` in `scripts/check-physics-conformance.mjs`, which
also compares complete native/Wasm snapshots and checkpoints. Remove the patch when
an upstream Parry release spans the whole face for faces with more than four vertices
and these regressions pass.

## Deferred BVH wait patch (2D and 3D)

`src/pipeline/physics_pipeline/mod.rs`, `PhysicsPipeline::join_deferred_bvh_optimize`,
in both Rapier forks. A step hands its broad-phase tree optimization to the pool with
`rayon::spawn` and collects the result later in the same step. Upstream collects it
with a blocking channel `recv`, on the worker that spawned it. Rayon does not promise
to wake another worker for such a job (`rayon-core`, `Sleep::new_internal_jobs`: "in
that case the existing thread should eventually pop the job"). When the wake-up is
missed, the job stays in the queue of the worker that is blocked on it, every other
worker sleeps and the step never returns. A sample of a hung test process showed that
worker blocked and every other worker asleep. Pools of one worker already ran the pass
inline upstream.

The blocking wait can also hang after another worker has taken the job. On a tree of
more than 2048 leaves the pass itself waits inside Rayon, where its worker may pick up
the step of another world on the same pool. That step's narrow phase calls
`rayon::broadcast`, which needs every worker, including the blocked one.

The patched wait keeps serving the worker's own queue, broadcasts included, until the
result is there; with nothing to run it sleeps on the channel for 50 microseconds at a
time. The pass and the point where its tree is put back are unchanged, so results,
checkpoints and serialization are too.

Regressions, in `engine_physics/tests/step_pool.rs` and
`engine_physics2d/tests/step_pool.rs`: `a_step_finishes_while_every_other_worker_is_busy`
hangs every time without the patch; `worlds_that_share_a_pool_all_finish` covers the
second case and depends on timing. Remove the patch only when upstream no longer blocks a
pool worker on a job it spawned (read `join_deferred_bvh_optimize`) and both pass.

## Package checksums

- `rapier3d-0.36.0.crate`: SHA-256 `c2e2b20538584bb3ba5bfe6a66c2d9a242ee17d15e5398be0fa35279c7d73739`
- `parry3d-0.31.1.crate`: SHA-256 `7b626edc0b497dba4bdf6e1e0797895294ed9f61dac2bd28cb5d34d37ad2ca7e`

## HTTP connection worker reservation

`tiny_http-0.12.0` retains the exact crates.io runtime sources, MIT and Apache-2.0
licenses, README, original manifest and Cargo VCS metadata. Its unused upstream
examples, benches, external tests and dev dependencies are omitted. Rust source
is normalized by the same pinned formatter as the physics dependencies.
`engine_cli` uses a direct versioned path dependency, so independent game
workspaces inherit the fix without requiring consumer `[patch]` tables. The
existing recursive SDK fingerprint includes these source and manifest files;
`vendored_http_source_participates_in_application_identity` guards that contract.

The only runtime change is in `TaskPool::spawn_locked`: queued connections reserve
idle workers. Under the queue mutex, a new connection starts a worker whenever
`waiting_tasks <= queue.len()`. Previously a burst could enqueue two connections
against one waiter; the first worker then blocked reading its persistent socket,
leaving the second connection unprocessed until another socket closed. The
allocation condition preserves the existing thread growth and shutdown behavior;
it does not introduce a global thread or socket limit. The small helper extraction
allows the regression to hold the queue lock across both submissions, exercising
the failing interleaving deterministically instead of relying on a timing race.

Primary upstream checked on 2026-10-06: the latest published release is still
[0.12.0](https://github.com/tiny-http/tiny-http/releases/tag/0.12.0), and the
[current task-pool source](https://github.com/tiny-http/tiny-http/blob/e90289c6a2435e020c850fd308936b2d8906252c/src/util/task_pool.rs)
still ignores queued reservations. Remove this local patch when a published
release supplies equivalent behavior and passes the regression.

The deterministic regression fails against the original condition: only the
first connection starts before it is released. The patched pool starts both.
`tests/worker_http.rs` also verifies eight actual persistent HTTP connections all
receive their responses before any client closes. Both tests are included by
`engine_cli/tests/http_workers.rs`, so normal workspace CI runs them without
adding the old upstream test-only dependencies. Fast standalone pool check:

```sh
rustc --edition 2018 --test crates/vendor/tiny_http-0.12.0/src/util/task_pool.rs -o /tmp/engine-http-workers
/tmp/engine-http-workers
```

Archive SHA-256: `tiny_http-0.12.0.crate`
`389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`.
The original SDK84 browser failure remains retained: one Studio module received
no response before navigation timed out. This patch fixes a reproduced starvation
path consistent with that trace; the original trace contains no server stack that
could establish that specific scheduling interleaving. Browser timeouts, retry
policy and assertion gates are unchanged.

## Joint substep load observation (2D and 3D)

`ImpulseJoint.peak_impulses` is a serialized diagnostic spatial vector. The engine
zeros it before each complete physics step. At a synchronized worker barrier
after each biased solve, `JointConstraintsSet::record_peak_impulses` records peak
absolute constraint-row impulses for the current solver-body group, including
scalar, generic and SIMD rows. Friction/internal unsupported rows are skipped.
The worker stage only writes this diagnostic field; solver inputs, warm starts,
velocities and integration formulas are unchanged. It is not read by the solver.

Final-substep writeback alone loses an earlier impact when later substeps have
zero load. The engine uses the observed per-axis peak norms for explicit break
thresholds. These are conservative solver-load envelopes, not net body forces.
The field is included in complete backend checkpoints with a new engine backend
identity. Engine fixtures `rope_break` in both physics crates and
`scripts/check-mechanism-expansion.mjs` verify the impact regression and exact
native/Wasm continuation; retain the patch on vendor upgrades until an equivalent
upstream per-step observation passes that regression. Clear the field explicitly
if using the vendored backend outside the engine bridge.

## MOLDPAK1 runtime

`mold-runtime-0.1.0` is the `crates/mold-runtime` directory of
https://github.com/alexmeckes/mold at tag `v0.4.1`, commit
`34158d70f578562351fc1dab333fc520074ff96c`. The crate declares `MIT OR Apache-2.0`;
upstream ships no licence text files at that tag. It reads `.moldpack` archives
for `engine_assets`, `engine_navigation` and `engine_physics`.

It was a Cargo git dependency. Cargo clones a git dependency's whole history, about
1 GB here, to build this one small crate. The copy removes that download and keeps
builds independent of the other repository.

`src/` is byte-identical to upstream, with no local patch. `Cargo.toml` only writes
out the fields that upstream inherits from its workspace; `Cargo.toml.orig` is the
original. The upstream example and integration test are omitted.

To update, copy `src/` and the manifest from a newer Mold tag, write out the inherited
fields again, record the tag and commit here, and run the `moldpack` tests in
`engine_assets`, `engine_navigation`, `engine_physics` and `engine_render`. Change the
format in Mold first, so that its writer and this reader stay in step.
