# Rotation-aware body sweeps

`engine_physics::test_rotation_sweep` and `engine_physics2d::test_rotation_sweep`
query two explicit rigid paths without moving either body. The shared
`engine_core::rotation_sweep` contract returns a conservative first-contact
candidate, world witnesses/normals, both sampled body poses, child indices and
signed separation. Callers choose the response.

```rust
use engine_core::{kinematic_commands::KinematicPose, rotation_sweep::*};

let door = RotatingBodyPath {
    body: world.entity_lifetime(door_id).ok_or("Missing door")?,
    from: KinematicPose {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
    },
    displacement: [0.0; 3],
    pivot: [0.0; 3], // hinge in body-local admitted meters
    axis: [0.0, 0.0, 1.0], // fixed world axis
    angle: std::f32::consts::FRAC_PI_2,
};
// Construct a second RotatingBodyPath from the other body's explicit world pose.
// A stationary path has zero displacement and angle, and still supplies a unit axis.
let result = engine_physics::test_rotation_sweep(world, &RotationSweep {
    initial_contact: InitialContact::Stop,
    a: door,
    b: obstacle_path,
    max_pair_tests: MAX_ROTATION_PAIR_TESTS,
    max_samples: 4096,
})?;
```

## Path and geometry

Both paths cover the same normalized interval `[0,1]`. `from` is the world body
origin/orientation. `pivot` is body-local **after scale**, in admitted physical
meters; it is not an entity reference. The pivot translates by `displacement`
while the body rotates around it about the fixed world `axis`. `angle` is signed
radians, bounded to ±2π. Explicit turns preserve winding even when endpoint
quaternions represent the same orientation. No shortest-arc inference, acceleration,
changing axis, live velocity or queued-command prediction is performed.

`pose_at(fraction)` samples a validated path with portable scalar math. It
normalizes the admitted input quaternion and axis. XY paths require pivot,
translation and displacement Z=0, and a ±Z axis. The pivot length is at most
1,000 meters. Origin/displacement bounds follow [motion tests](motion-tests.md);
nonzero rotations additionally require the complete conservative body-origin
orbit about the translating pivot to fit ±100,000 meters on every axis. This
whole-orbit guard may reject a near-boundary path whose shorter arc would fit.

Collider scale, offsets and convex compound children come from the last reconciled
physics state. Source geometry uses actual convex parts, not solid compound AABBs.
Parent transforms are not reapplied to world poses. Both fixed, dynamic, kinematic
and controller bodies can be queried without gaining movement authority. Nonconvex
meshes and heightfields are outside this pair-query contract.

The query shares [relative-motion filtering](relative-motion.md): validate both
live/admitted incarnation pins first, then filter either inactive body, either
sensor, failed mutual groups or an admitted pair exception, in that order.
`filtered` distinguishes skipped pairs from geometrically clear paths. Pending
component edits are not reconciled by a query. Pause does not prevent observation.

## Conservative advancement and limits

Each child uses a swept sphere around its translating pivot for broadphase. This
contains every intermediate orientation, including full revolutions; endpoint
shape bounds alone cannot establish clearance. Narrowphase uses convex contact
queries and a bound on relative point speed: relative pivot translation plus each
angular travel multiplied by its maximum child radius. Each advance consumes only
90% of the estimated contact-free interval. Advancement follows that motion bound rather than fixed angular samples,
so clear endpoints do not exclude an intermediate crossing.

The contact tolerance is **0.0001 meters**. A hit can have positive separation up
to that tolerance; it is a conservative proximity candidate, not proof of exact
intersection. Witnesses are sampled in both child frames at the reported fraction.
Normals point outward from their respective shapes. A tolerance candidate may
stop a near miss; the query does not promise an exact mathematical time of impact
or a clearance margin on a `None` result. Floating-point geometry limits apply.

`InitialContact::Stop` (the serde default) stops on initial overlap, touching and
within-tolerance proximity. `InitialContact::AllowSeparation` can advance through
nonpenetrating contact only after certifying a separating plane over the complete
interval; it never excludes a pair from later re-entry tests. See
[contact-aware movement](contact-motion.md) for geometry, work bounds and limits.
`penetrating` means strict negative separation at zero. Sweeps do not recover
penetration; the explicit `Recover` movement command is separate.

- `max_pair_tests`: 1..65,536, counting **every** child pair, including broadphase
  misses. Both child lists must be completely considered even after a zero-time hit.
- `max_samples`: 1..65,536 total contact queries and support-point extrema evaluations across all pairs. It is not
  a per-child allowance. Broadphase misses use no contact samples.
- Exhausted budgets, unsupported geometry, nonfinite calculations or stalled/lost
  conservative numerical progress return an error. They never return a partial
  earliest hit or silently declare clearance. Difficult grazing paths can exhaust
  the budget; callers must handle the error explicitly.
- Equal reported fractions retain A's child order, then B's child order. A single
  convex collider uses child index zero. Child preparation retains existing
  admitted collider capacity limits.

These are bounded numerical observations, not reservations or solver execution.
For bounded collision-aware execution, use [rotation moves](rotation-moves.md).
Existing [kinematic commands](kinematic-commands.md), [slide queries](slide-tests.md)
and fixed-orientation [relative sweeps](relative-motion.md) retain their contracts.

## Saves and discovery

Queries borrow `&EngineWorld` and never step, wake bodies, publish events, consume
commands or install saved state. Retain results in explicitly registered game data.
Use `RotationSweepResult::validate::<2/3>()` for structure and
`validate_history::<2/3>(world)` in a restore validator. Both saved paths and sampled
poses remain historical; validation never reruns the query, refreshes geometry or
repins replaced UUIDs. Expired pins fail new queries but remain valid provenance in
saved observations. Validation is not a proof that arbitrary data came from physics.

The installed kinematic resource advertises `kinematic_contract.rotation_sweep`.
This trusted Rust API adds no checked callback permission or authoring transport.
Rebuild matching native/Wasm artifacts after catalog changes; exact saves retain
simulation/catalog compatibility requirements.

## Repeatable verification

```sh
cargo test --locked -p engine_runtime --test it -- rotation_sweep:: relative_motion::
node crates/engine_runtime/examples/verify_rotation_sweep.mjs test-results/rotation-sweep-proof
```

The existing body-query fixture checks a rotating door against a thin post with
clear endpoints, a full turn, signed/world-axis rotations, off-center pivots,
compound radial gaps/child hits, shared translation plus rotation, initial contact,
filters, pause and historical save continuation after both endpoint replacements.
Native tests add malformed paths, dimensional bounds, bounded work and corrupted
saved observations. Complete native-dev/release-Node-Wasm results, snapshots and
checkpoints match exactly. This is CPU/runtime evidence, not GPU/device or
performance evidence.

The verifier uses the existing repository cache and two Cargo jobs, requires pinned
Rust/Wasm tools, wasm-bindgen 0.2.129 and 12 GiB free, and writes compressed traces
and artifact hashes into a fresh directory. Node bindings are temporary. See the
[acceptance record](../evidence/rotation-sweeps-acceptance.json).
