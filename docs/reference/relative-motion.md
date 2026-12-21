# Two-body relative-motion queries

`engine_physics::test_relative_motion` and `engine_physics2d::test_relative_motion`
find the earliest geometric impact between two explicit translation paths. Both
use `engine_core::relative_motion::{BodyMotionPath, RelativeMotionTest,
RelativeMotionResult}`. They borrow `&EngineWorld` and never move bodies, step
physics, wake sleepers, consume commands, publish events or reconcile edits.

```rust
use engine_core::{kinematic_commands::KinematicPose, relative_motion::*};

let a = world.entity_lifetime(body_a).ok_or("Missing first body")?;
let b = world.entity_lifetime(body_b).ok_or("Missing second body")?;
let result = engine_physics::test_relative_motion(world, &RelativeMotionTest {
    a: BodyMotionPath {
        body: a,
        from: KinematicPose {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        },
        displacement: [4.0, 0.0, 0.0],
    },
    b: BodyMotionPath {
        body: b,
        from: KinematicPose {
            translation: [4.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        },
        displacement: [-4.0, 0.0, 0.0],
    },
    max_pair_tests: MAX_RELATIVE_PAIR_TESTS,
})?;
// Inspect result.filtered and result.hit before choosing a response.
```

Both displacements cover the same normalized interval `[0, 1]`. Origins and
orientations are explicit world body poses, with fixed orientations throughout.
Scale, collider-local offsets and compound child geometry come from the most
recently admitted physics state. Parent transforms are not reapplied. No velocity,
timestep, queued target, acceleration or rotational trajectory is inferred.

## Geometry, filters and work

Both bodies must have current live incarnations and matching admitted colliders.
Fixed, dynamic, kinematic and controller bodies may be queried; querying grants
no movement authority. Convex shapes and compounds of convex children are supported.
AABBs only reject distant pairs; narrowphase tests preserve actual compound gaps.
Nonconvex triangle meshes and heightfields are outside this pair-query contract.

Filtering is symmetric: either inactive body, either sensor, failed mutual
collision groups, or an admitted pair exception produces `filtered` with no hit
and zero pair tests. Reasons are selected in that order. Both incarnations are
validated **before** filtering. This differs from the single-source
[motion test](motion-tests.md), which permits an inactive hypothetical mover.
Pending component/filter edits are not sampled until reconciliation. Pause does
not prevent querying explicit paths. One-way character policy is not inferred.

`max_pair_tests` is 1..65,536. After whole-body swept-AABB rejection, every child
pair counts, including child-AABB misses. The complete enumeration must fit the
budget even if an early pair hits at time zero. Exhaustion, unsupported geometry
and nonconvergent casts return errors with no partial result. Shape preparation
remains bounded by the existing admitted collider capacities. Equal-time hits
retain the first pair in A's child order, then B's child order.

Positions, displacement components and complete endpoints are finite within
±100,000 meters. Quaternions are normalized XYZW. XY requires position/displacement
Z=0 and quaternion X=Y=0. There is no margin, shape inflation or automatic recovery.
Strict initial penetration reports impact at zero with `penetrating=true`.
Touching reports zero when relative motion enters the surface or is zero;
tangential/separating touching is allowed and has no initial blocking hit.

## Observations and saves

- `filtered=None, hit=None` means the complete tested pair had no impact.
  A filtered pair makes no geometric-clearance claim.
- A hit contains the normalized impact fraction, both body poses at that fraction,
  both world-space witness points and outward normals, and both child indices.
  Witnesses use each moving child's frame **at impact**. Initial penetration can
  have distinct witness points. Indices are `u32`; a single convex shape uses zero.
- `request` retains both original incarnation pins and paths. These are historical
  observations, not reservations or references that follow a replacement UUID.
- The query installs no resource. Store retained results in registered game data;
  validate them with `validate::<2/3>()` and, in a restore validator,
  `validate_history::<2/3>(world)`. Validation checks structure and incarnation
  history without resampling geometry or requiring the old bodies to remain live.

Repeating the same query against an exact physics restoration gives the same
result. Saved results remain unchanged through destruction/replacement. New queries
using expired pins fail; obtain and reconsider new paths for replacement bodies.
Historical validation does not prove that an arbitrary user-supplied observation
was produced by the solver, and must not be used as movement authorization.

These are trusted Rust APIs advertised in the installed kinematic resource's
`kinematic_contract.relative_motion` descriptor. They introduce no checked access
capability or authoring transport. Callers own collision response and any subsequent
movement commands. Existing [kinematic sweeps](kinematic-commands.md) and
[slide queries](slide-tests.md) still sample stationary blockers; this operation
does not change their execution semantics or predict every body in the world.

## Repeatable checks

```sh
cargo test --locked -p engine_runtime --test it -- relative_motion::
node crates/engine_runtime/examples/verify_relative_motion.mjs test-results/relative-motion-proof
```

The existing body-query fixture covers head-on and perpendicular crossings,
overtaking, equal-speed and separating paths, initial overlap/touch, explicit
orientations, moving compound gaps/children, symmetric filters, pause, both
endpoint replacements and saved historical continuation. Native tests also cover
malformed requests, planar bounds, moving world witnesses, work exhaustion and
corrupt observations. Complete native-dev/release-Node-Wasm results, snapshots and
checkpoints are compared exactly. No new game, browser/device or performance claim.

The verifier requires pinned Rust/Wasm tools, wasm-bindgen 0.2.129, 12 GiB free and
a fresh output directory. It uses the repository target with two Cargo jobs and
retains compressed traces and artifact hashes. Node bindings are temporary. See
[acceptance evidence](../evidence/relative-motion-acceptance.json).

For two explicit paths that also rotate, use [rotation-aware sweeps](rotation-sweeps.md).
They are a separate read-only pair query with conservative proximity/touch handling
and explicit work limits; they do not change this API's movement semantics.
