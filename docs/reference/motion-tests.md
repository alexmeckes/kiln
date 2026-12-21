# Read-only body motion tests

Use `engine_physics::test_motion` or `engine_physics2d::test_motion` to ask where an
existing body's collider would stop from a hypothetical pose. Both accept the
shared `engine_core::motion_test::{MotionTest, MotionTestResult}` contract. The
query borrows `&EngineWorld`: it does not step physics, move bodies, consume queued
commands, publish events, wake bodies or reconcile authored edits.

```rust
use engine_core::{kinematic_commands::KinematicPose, motion_test::MotionTest};

let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let result = engine_physics::test_motion(world, &target, &MotionTest {
    from: KinematicPose {
        translation: [0.0, 1.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
    },
    displacement: [2.0, 0.0, 0.0],
    margin: 0.001,
})?;
// result.end is the hypothetical body pose after stopping.
// result.travel/remainder are world-space displacement.
// result.hit carries the blocker incarnation, normal, point and impact fraction.
```

Use this for custom movement decisions, chained slide queries, dash previews and
placement checks. A zero displacement reports contact at the supplied pose. To
execute ordinary kinematic movement, submit a separate
[`MoveAndCollide`](kinematic-commands.md) command. For a freely specified convex
shape without an existing body, use the dimensional `shape_cast` query instead.

For two explicitly moving bodies, use [relative-motion queries](relative-motion.md).
They report pair impact geometry without changing this API's stationary-blocker
sampling or applying a collision response.

## Geometry and filtering

`from` supplies the hypothetical **body origin and orientation**, not a collider
center. The query preserves the admitted collider's scale, local offset and
compound-child transforms. It accepts nonsensor convex and compound source
colliders on fixed, dynamic, kinematic or controller bodies. Querying a body does
not grant authority to move it. Inactive sources can still be tested; inactive
blockers and sensors are skipped. Source collision masks and admitted pair
exceptions apply automatically. Equal-time hits resolve by stable UUID and then
mover child order. Parent transforms are not reapplied to a supplied world pose.

The query and `MoveAndCollide` share the same narrow-phase resolution and margin
calculation. Fixed orientation, stationary sampled blockers, initial penetration
and touching behavior follow the [sweep contract](kinematic-commands.md#collision-aware-translation).
There is no automatic sliding, depenetration, rotational sweep, carrier policy or
relative-motion prediction. `margin` backs off along displacement; it does not
inflate shapes or establish clearance on every side.

Use [slide tests](slide-tests.md) to chain bounded sweeps with retained contact-plane
projection and ordered observations. The single-segment query stays unchanged.

Use [recovery tests](recovery-tests.md) for an explicit overlap-separation suggestion
with multiple shape-pair contacts and unresolved status. Motion tests never invoke
recovery implicitly.

## Which state is queried

The query reads the **most recently reconciled physics state**. Direct component
edits made before the next physics boundary are not reconciled by a query. Query
after that boundary (or after successful zero-time candidate reconciliation) to
observe the admitted edit. The explicit source pose does not override blocker
poses, filters or source geometry. Queued commands are neither executed nor
predicted. Pause does not prevent observation.

An expired source incarnation, absent admitted collider or newly replaced source
that has not been reconciled returns an error. Invalid numbers, nonplanar XY
requests, unsupported geometry and nonconvergent casts also fail explicitly.
Blocker identities describe the sampled physics state and remain historical
provenance, even if an entity is later removed or replaced. Recheck an incarnation
before using a retained result to address a live entity.

## Bounds, predictions and saves

World coordinates, displacement components and the full requested endpoint are
bounded to ±100,000 meters. Quaternions must be finite and normalized; XY requires
Z=0 for positions/displacements and X=Y=0 for quaternion components. Margin is
finite within 0..1 meters. Existing collider/body capacity bounds apply; queries
do not allocate retained engine state or a new query index.

Results include the source incarnation, supplied start, hypothetical end,
endpoint-derived travel, remaining displacement and optional historical hit.
Small floating-point remainders can exist on clear paths. The hit fraction is
before margin backoff. Results are observations, not reservations: actual movement
may differ if geometry, filters, activity or other bodies change before execution.
Queries have no timestep and do not check command velocity limits, movement
ownership, parent-local endpoint admission or queue capacity. Successful prediction
does not imply a later command will be accepted.

Requests and results serialize as ordinary data. The query installs no saved
resource; retained game observations belong in explicitly registered game data.
Restoring a physics checkpoint preserves the sampled geometry, so repeating the
same query yields the same result. Restore does not automatically refresh a
previously retained result or repin its entity identities.

These are trusted Rust APIs, like the existing physics queries. They add no checked
system capability or authoring transport that could bypass access restrictions.
The installed kinematic resource descriptor advertises the shared query types and
bounds of the sweep contract for discovery.

## Verification

```sh
cargo test --locked -p engine_runtime --test it -- motion_test:: kinematic_sweeps::
node crates/engine_runtime/examples/verify_motion_test.mjs test-results/motion-test-proof
node crates/engine_runtime/examples/verify_kinematic_sweeps.mjs test-results/sweep-proof
```

The existing pusher/wall fixture compares predictions with execution for thin
walls, filtering, touching/overlap, compounds, composed scale/parents and corners.
The query fixture checks hypothetical origins/orientations, chaining, queued work,
pause, inactive sources, fixed/dynamic query authority and replacement history. Complete
checkpoints and snapshots remain unchanged by repeated queries; queries also match
after exact restoration. Native-dev/release-Node-Wasm verifiers compare complete
results and state. These are CPU/runtime checks, not browser rendering or
performance evidence. Both reuse the shared cache and require fresh output paths
and 12 GiB free.

[Acceptance evidence](../evidence/motion-tests-acceptance.json) records the checked sources,
matching artifacts, regression results and bounded storage cleanup.
