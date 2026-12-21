# Read-only overlap recovery

`engine_physics::test_recovery` and `engine_physics2d::test_recovery` suggest a
bounded translation for an existing body's collider at a hypothetical pose. They
share `engine_core::recovery_test::{RecoveryTest, RecoveryTestResult}`. The query
borrows `&EngineWorld`; it does not move/wake bodies, consume commands, reconcile
live edits or alter snapshots/checkpoints. Applying a correction is a separate,
explicit decision by the movement owner.

```rust
use engine_core::{kinematic_commands::KinematicPose, recovery_test::RecoveryTest};

let target = world.entity_lifetime(body_id).ok_or("Missing body")?;
let recovery = engine_physics::test_recovery(world, &target, &RecoveryTest {
    from: KinematicPose {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
    },
    clearance: 0.001,
    max_distance: 0.5,
    max_iterations: 8,
})?;
if !recovery.unresolved {
    // recovery.end is a hypothetical placement, not an applied move or reservation.
    // The authorized movement owner decides whether/how to use it.
}
```

Use this for spawn placement checks, explicit correction after a teleport, or
custom motor recovery. Ordinary kinematics can apply an accepted result through
a separate [`Teleport`](kinematic-commands.md) command. Prefer the explicit
[`Recover` command](contact-motion.md) when correction should be recomputed from
the execution boundary and applied only if fully satisfied. Dynamic bodies and
character/platform adapters retain their existing movement authority. Queries
on their geometry do not bypass that authority. Recheck the scene and identities
if anything changes before application.

## Contacts and geometry

Source geometry, scale, local offsets, admitted filters, source incarnation checks
and state visibility follow [motion tests](motion-tests.md). The supplied pose is
a world-space body origin/orientation; parent transforms are not applied twice.
Inactive sources can be queried, while inactive blockers and sensors are skipped.
Source sensors and nonconvex source colliders reject. The query works while paused.

Each contact includes a historical blocker incarnation, source part index,
optional blocker compound-part index (including generated tile compounds), world points on both shapes, the outward
blocker normal and signed separation (negative means penetration). Compound
children are sampled independently, preserving gaps and contacts on opposing
children. Contacts are ordered by blocker UUID, source child and blocker child.

These are **closest contacts per shape pair**, not full solver manifolds. A convex
pair contributes one contact; a noncompound mesh blocker contributes its backend's
closest/deepest contact for each source child. The query does not enumerate all
mesh triangles or all face contact points. Contacts at positive separation within
`clearance` may be included. Contact points and part indices describe the sampled
geometry; they must not be treated as live references after replacement or reimport.

## Bounded suggestion and final status

The query samples the initial pose, projects separation deficits in stable contact
order, and resamples after each proposed translation. It never changes orientation
or silently runs the physics solver. Newly encountered blockers participate in the
next sample. Conflicting constraints, concave geometry or a tight space can remain
unresolved: this local procedure is not a global nearest-valid-placement search.

`initial_contacts` describe the supplied pose. `remaining_contacts` describe the
returned `end`, including when a limit stops progress. `correction` is endpoint
minus start. `unresolved` is true when any final sampled separation is less than
`clearance - RECOVERY_TOLERANCE`; the tolerance is **0.00001 meters**. Status is:

| Status | Meaning |
| --- | --- |
| `satisfied` | Final sampled clearance is satisfied within tolerance; the correction may be zero. |
| `distance_limit` | No further step fits the total correction-path budget. |
| `iteration_limit` | The configured number of correction steps was exhausted. |
| `stalled` | Conflicting projections or floating-point rounding produced no movement. |
| `position_limit` | The proposed body origin would leave the world-coordinate bounds. |

A satisfied result guarantees only the sampled final geometric clearance within
tolerance. It does not guarantee a collision-free correction path or predict
moving blockers. Suggested correction can increase some individual overlaps along
the way. Do not apply unresolved suggestions as if they were safe placements.
`MoveAndCollide` and `test_motion` retain their original stop-on-overlap behavior;
neither invokes recovery implicitly. [Slide tests](slide-tests.md) likewise stop on
penetration; their zero-distance recovery sample only distinguishes touch.

## Capacity, validation and state

- Clearance is finite within 0..1 meters. Unlike motion-test margin, this is a
  desired geometric gap, not a backoff along displacement.
- Maximum distance is finite within 0..10 meters and bounds the **total actual
  rounded correction-path length**, including reversals. Zero allows inspection
  without correction. The result reports `distance_used`.
- Iterations are 1..16. Every accepted correction step is followed by a complete
  sample, including the last step. The result reports completed `iterations`.
- Each sample admits at most 64 contacts. A query admits at most 65,536 top-level
  candidate child-pair tests, including child AABB rejection, reported as
  `pair_tests`. Whole-body AABBs reject distant compounds first. Mesh-internal triangle work
  remains bounded by the existing admitted geometry limits, not this counter.
- Contact overflow, pair-work exhaustion, invalid numeric geometry and unsupported
  narrow-phase queries return errors. No partial result can claim success.
- Coordinates remain within ±100,000 meters. Rotation is a normalized XYZW
  quaternion; XY queries require Z=0 position and X=Y=0 quaternion components.

The query installs no retained resource and performs no cleanup on restore.
Requests/results serialize as ordinary data; retained gameplay observations belong
in registered game state. Repeating a query against an exactly restored physics
checkpoint reproduces its result. Previously retained results remain historical;
restore does not refresh contacts or repin identities. These are trusted Rust APIs,
not additional checked-system permissions or authoring transports. Discovery lists
the shared types, limits and read-only contract on both kinematic descriptors.

## Verification

```sh
cargo test --locked -p engine_runtime --test it -- recovery_test:: motion_test:: kinematic_sweeps::
node crates/engine_runtime/examples/verify_recovery_test.mjs test-results/recovery-proof
```

The existing pusher/wall fixture covers multiple contacts, corners, compound movers
and blockers/gaps, impossible tight spaces, distance limits, touching/clearance,
rotation/scale, filtering, inactive sources, pause, hypothetical poses, explicit
application and replacement history. It checks complete state before/after queries,
serialized observations, exact restore and save continuation. Separate regression
cases exercise contact/work overflow, source expiry, generated tile indices beyond 255, world-coordinate bounds and
large-coordinate rounding without overspending correction distance. Satisfied
positive-clearance poses are also checked through the independent motion-query path. Native-dev and
release Node-Wasm compare full results and checkpoints. The helper reuses the
shared target, requires 12 GiB free and a fresh output directory, and creates no
game. These are CPU/runtime checks, not device rendering or performance evidence.

[Acceptance evidence](../evidence/recovery-tests-acceptance.json) records source/artifact hashes,
regression and parity checks, discovery, documentation and bounded build cleanup.
