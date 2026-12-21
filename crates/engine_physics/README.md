# 3D physics components and bridges

Install `PhysicsPlugin` in the application builder. `PhysicsTypesPlugin` registers the
same authored types and cross-component validation without running a simulation.
The application catalog exposes the schemas and bounds.

This crate owns 3D physical transform authority. Dedicated XY simulation lives in
`engine_physics2d`; see its [contract](../../docs/reference/physics2d.md). Gameplay behaviors
may request movement through typed plugin adapters, but must not write a physical
transform or consume a rig's root motion a second time.

## Find the implementation

| Responsibility                                     | Source                                                                                                     | Contract                                                                                                                                                                 |
| -------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Registration, solver lifecycle and checkpoints     | [lib.rs](src/lib.rs)                                                                                       | [Code map](../../docs/history/code-map.md)                                                                                                                                       |
| Capsule motors and explicit per-tick displacement  | [character.rs](src/character.rs), [character_motion.rs](src/character_motion.rs)                           | [Character root motion](../../docs/reference/character-root-motion.md)                                                                                                             |
| Convex/compound/mesh geometry and filtered queries | [convex.rs](src/convex.rs), [collision_prepare.rs](src/collision_prepare.rs), [queries.rs](src/queries.rs) | [3D geometry](../../docs/reference/physics3d-geometry.md)                                                                                                                          |
| Joint declarations and Rapier constraints          | [joints.rs](src/joints.rs), [joints_backend.rs](src/joints_backend.rs)                                     | [Joints](../../docs/reference/physics-joints.md)                                                                                                                                   |
| Optional feature bridges                           | [camera.rs](src/camera.rs), [root_motion.rs](src/root_motion.rs), [navigation.rs](src/navigation.rs)       | [Camera obstruction](../engine_features/README.md#follow-camera-obstruction), [root motion](../../docs/reference/character-root-motion.md), [navigation](../../docs/reference/navigation.md) |

`PhysicsCameraPlugin`, `PhysicsRootMotionPlugin` and `PhysicsNavigationPlugin` are
explicit application choices. Navigation and root motion cannot both own a
character's displacement. Their guides define installation and scheduling order.
Run commands below from the repository root; select the affected tests before
crate-wide or native/Wasm checks.

## Jointed mechanisms

`engine.physics_joint@1` connects two rigid-body UUIDs with a fixed, revolute,
prismatic or spherical constraint. Hinges and sliders support limits and bounded
force-based motors. `engine.physics_joint_state@1` exposes their position, velocity
and positional constraint error to game systems, agents and scenario assertions.
The [joint guide](../../docs/reference/physics-joints.md) defines body-local meter frames,
motor units, lifecycle, prefab references and checkpoint validation. The runnable
`examples/physics-joints.scene.json` lab demonstrates all four types.

## Capsule characters

A character entity needs these components:

```json
{
  "engine.transform3d@1": {
    "translation": [0, 1, 0],
    "rotation": [0, 0, 0, 1],
    "scale": [0.8, 1.8, 0.8]
  },
  "engine.rigid_body@1": {
    "kind": "kinematic",
    "mass": 70,
    "restitution": 0,
    "friction": 0.6,
    "velocity": [0, 0, 0],
    "gravity_scale": 0
  },
  "engine.collider@1": { "shape": "capsule", "sensor": false },
  "engine.character_controller@1": {},
  "engine.character_motor@1": {}
}
```

Capsule X and Z are its diameter; Y is its **total** height, including round caps.
The capsule remains upright in its explicit gravity frame (world Y by default). Yaw and nonphysical parents with positive
uniform world scale are supported. Keep a visual character/rig on a separate entity
when its scale or animation should not change the collision capsule.

In a system ordered before `physics.step`, clone `CharacterMotor`, assign
`desired_velocity: [world_x, world_z]` in meters/second, and optionally set `jump`.
Insert the motor back into the world. Speed is clamped to `CharacterController.max_speed`.
Jump is a consumed request, accepted only with walkable support; the game owns button
edges, input buffering, and any coyote-time policy. Continuously setting jump requests
another jump whenever the character lands.

After `physics.step`, read `grounded`, `ground_normal`, `vertical_velocity`, and
`applied_velocity`. The latter is actual world displacement divided by the fixed tick
duration. Ground normal is zero in the air. Grounded requires a surface within the
capsule skin plus Rapier's 0.05-meter support margin, below the configured slope angle.
Steep walls cannot restore jump eligibility. `character.jumped` and `character.landed`
events accompany transitions. Sensors never block movement and still produce the
ordinary sensor enter/exit events.

Sensor events describe overlap at completed tick boundaries. They are not continuous
trigger sweeps: a sufficiently fast character can cross a thin sensor between two
ticks without an enter/exit event. Use suitably sized triggers for the configured speed.

Ordinary kinematic bodies also enable kinematic/fixed and kinematic/kinematic
sensor pairs. Published pair IDs are sorted lexicographically; neither endpoint
is implicitly “the sensor.” The diagnostic event ring retains only 256 events
across ticks. Filter its tick and both endpoints when inspecting it; use explicit
queries or producer-owned state when gameplay requires lossless delivery.

Default controller settings are 12 m/s planar speed, 7 m/s jump speed, 20 m/s²
downward gravity, 50 m/s terminal fall speed, a 45-degree walkable slope, 0.3-meter
autostep, 0.15-meter downward ground snap, and 0.02-meter skin. Controller gravity is
independent of `PhysicsSettings.gravity`. Autostep excludes dynamic bodies; it requires
a landing surface at least one quarter capsule diameter wide. A step may be at most
half the capsule height. A skin may be at most one quarter its diameter. Setting step
or snap to zero disables that behavior.

Sweeps exclude the character itself and all sensors. Characters resolve in stable
entity-ID order and later sweeps see the earlier characters' resolved positions.
This is deterministic priority, not a symmetric crowd solver. There are at most
128 controllers and 2,048 total bodies. Dynamic bodies can obstruct movement; there is
optional bounded virtual-mass pushing as described below. Moving kinematic obstacles use Rapier's
contact/friction behavior, rather than an authored platform attachment system.

## Per-tick displacement and yaw

Add `engine.character_motion@1: {}` to a character to select explicit displacement
mode. In a system **before `physics.step`**, call:

```rust
submit_character_motion(world, character_id, CharacterMotionRequest {
    tick: context.tick,
    displacement: [world_dx, 0.0, world_dz],
    delta_yaw: world_y_radians,
})?;
```

Displacement is world meters for this tick, independent of collider dimensions and
visual scale. Y must be exactly zero: `CharacterMotor.jump`, gravity, support, steps,
sliding and ground snap keep their existing vertical behavior. Planar length must
not exceed `max_speed / 60`; admission permits only relative `8 * f32::EPSILON`
arithmetic roundoff and never clamps intent. A zero maximum admits exactly zero,
including subnormal inputs. Components are bounded to ±2 meters, and yaw to ±τ.
Yaw left-multiplies the body rotation about upright world Y **after the sweep**;
an upright capsule's collision shape is invariant under that turn.

A missing request in this mode means zero authored planar displacement and zero
turn, with gravity/jump still active. It never falls back to velocity input:
`CharacterMotor.desired_velocity` must remain `[0, 0]`. Removing the component
before physics resumes the original velocity mode and clears its receipt history.
Without this component, the existing velocity arithmetic and serialized body-link
shape are unchanged.

`CharacterMotion.request` is consumed and cleared once. `receipt` then exposes:

| Field                                                                    | Meaning                                                                                                |
| ------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------ |
| `tick`                                                                   | Zero-based tick just completed.                                                                        |
| `requested_displacement`                                                 | Accepted planar world-space intent.                                                                    |
| `applied_displacement`                                                   | Exact final position minus initial position, including vertical motion, autostep and depenetration.    |
| `planar_residual`                                                        | Signed requested X/Z minus applied X/Z; may be negative if actual travel exceeds intent.               |
| `blocked`                                                                | Requested-direction projected shortfall exceeds `1e-5` world meters. Zero intent always reports false. |
| `delta_yaw`                                                              | Accepted turn, not a wrapped angle measured from the final quaternion.                                 |
| `start_translation`, `end_translation`, `start_rotation`, `end_rotation` | Exact physical world-pose endpoints.                                                                   |

`blocked` is a progress diagnostic, not a collision-contact detector, collision-cause
attribution, or scalar speed. Perpendicular slides and external correction are
retained in the actual vector. No blocked distance is accumulated for future ticks.
The old motor `applied_velocity` retains its existing controller translation/dt
meaning; use the receipt for exact final body endpoint accounting.

The helper accepts only the current unconsumed tick and rejects duplicate, stale,
future and post-physics submissions. For ordinary authored content use `{}`; an
explicit authored request must target tick zero. A checkpoint may contain an
unconsumed request for its current tick and will consume that request once after
restore. An empty mode inserted after physics is a valid pending state and starts
producing receipts next tick. Insert mode/config changes before physics when they
must affect the same tick. Late output edits or removal fail authority validation.

Physics caches the completed receipt independently in its body link. Restore
checks exact cache/component equality, the last-completed-tick boundary, physical
endpoints, and receipt arithmetic without performing another sweep. This detects
inconsistent state; it is not cryptographic proof of historical input. System
errors quarantine the runtime; they do not undo arbitrary prior plugin writes.

`cargo test -p engine_physics --test it --locked -- character_motion::` covers admission,
authoring diagnostics, collision/terrain behavior, parenting, late activation,
resigned receipt mutations and continuation. Run
`node crates/engine_physics/examples/verify_character_motion.mjs` for whole-result
native/Wasm equality, including full checkpoints and parented continuation.

## Static collision meshes

Use `Collider.shape = "trimesh"`, a **fixed** rigid body, and
`engine.trimesh_collider@1` (`TriMeshCollider`):

```json
{
  "vertices": [
    [0, 0, -3],
    [8, 4, -3],
    [0, 0, 3],
    [8, 4, 3]
  ],
  "triangles": [
    [0, 2, 1],
    [1, 2, 3]
  ]
}
```

Vertices are local coordinates. World scale is baked into geometry and body pose is
applied once. Meshes are two-sided and weld duplicate vertices to smooth internal
triangle seams. They can be open floors, ramps, and walls. Collision geometry is
explicit scene data; importing a visual GLB does not silently create collision data.

Each mesh permits 3–4,096 vertices and 1–8,192 triangles. Vertex coordinates must be
finite and within ±1,000. The scene permits 32,768 collision vertices and 65,536
triangles. Index bounds, zero-area triangles, dynamic meshes, incompatible capsule
dimensions, tilted controllers, nested physical bodies, and unsuitable parent
transforms are rejected by authoring and runtime validation.

## Replay and validation

Pinned Rapier/Parry sources live separately in `crates/vendor`, with the narrow
mesh-angle determinism patch documented in [their provenance note](../vendor/README.md).

Motor state lives in registered components. The versioned physics resource retains
Rapier solver/contact state, handles, cached geometry, and world/local transform
correspondence. Restore verifies this relationship before replacing the active world.
The controller's scratch query BVH is derived afresh each tick and contains no hidden
simulation state. Queries never run a second collision pipeline that mutates Rapier's
persistent islands before the main step.

`cargo test -p engine_physics --locked` covers rigid-body and character collisions,
sensor traversal, ceiling/jump rules, steps/slopes, transformed mesh/character parents,
simultaneous controller sweeps, teleport/new-obstacle admission, welded mesh geometry,
and exact checkpoint continuation. Native/Wasm game conformance additionally validates
the shared implementation across those targets; Wasm compilation alone is not parity
evidence.

## Sphere queries and camera integration

`sphere_cast(world, origin, direction, max_distance, radius, excluded_ids)` returns
an optional stable entity ID, sphere-center travel distance, world contact point
and normal. It normalizes direction, ignores sensors, supports at most 64 explicit
collider exclusions, and reports initial overlap at distance zero. It derives a
query BVH without changing solver/contact state, including at tick zero.

Install `PhysicsCameraPlugin` after `PhysicsPlugin` and `FeaturesPlugin` to resolve
opt-in follow-camera obstruction after both updates. See the feature crate's
[configuration and minimum-distance contract](../engine_features/README.md).
Camera resolution is observable checkpoint state and is validated against current
physics on restore; it does not silently weaken the checkpoint comparison.

A camera or obstruction setting inserted after `physics.camera_obstruction` has a
checkpointable pending state: no obstruction result yet, so the view uses authored
distance until the next bridge update. Existing results must match current geometry
exactly at checkpoint validation. Schedule configuration changes before the bridge,
or explicitly remove the old derived result when replacing the configuration late.

### Gravity frames and bounded pushing

An optional `engine.character_frame@1` declares `rotation` as a unit XYZW
quaternion. Its +Y is capsule up, gravity/jump use that axis, and motor
`desired_velocity` uses its X/Z plane. The composed body's up must match. Foot
probes follow this same body up. Source edits supply both frame and body pose;
there is no implicit rotation sweep or gravity-field sampling. Nonidentity frames
cannot combine with the current world-Y `CharacterMotion`, navigation,
root-motion or capsule-balance adapters. Without the component, existing world-Y
behavior and arithmetic remain.

Add `engine.character_push@1` with `mass` (0.001–100000kg virtual character mass)
and `max_force` (0–100000N total budget). Own-motion sweep contacts can push up to
16 distinct dynamic bodies, ordered by UUID. Reduced character/target mass and
relative normal velocity determine each impulse, capped by the remaining
`max_force/60` budget. Impulses act at actual swept contact points before the
solver. Carry and initial depenetration do not push. Kinematic characters still
use swept movement; this does not turn them into finite-mass dynamic bodies.
`CharacterPushState` saves the masses, velocities, contact geometry and impulses
and verifies the exact reduction on restore. Target UUIDs are history, not live
references. No global impulse is inferred from motor `applied_velocity`.
