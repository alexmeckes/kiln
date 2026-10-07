# Physics components

Install `PhysicsPlugin` in the application builder. `PhysicsTypesPlugin` registers the
same authored types and cross-component validation without running a simulation.
The application catalog exposes the schemas and bounds.

## Jointed mechanisms

`engine.physics_joint@1` connects two rigid-body UUIDs with a fixed, revolute,
prismatic or spherical constraint. Hinges and sliders support limits and bounded
force-based motors. `engine.physics_joint_state@1` exposes their position, velocity
and positional constraint error to game systems, agents and scenario assertions.
The [joint guide](../../docs/physics-joints.md) defines body-local meter frames,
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
    "kind": "kinematic", "mass": 70, "restitution": 0,
    "friction": 0.6, "velocity": [0, 0, 0], "gravity_scale": 0
  },
  "engine.collider@1": {"shape": "capsule", "sensor": false},
  "engine.character_controller@1": {},
  "engine.character_motor@1": {}
}
```

Capsule X and Z are its diameter; Y is its **total** height, including round caps.
The capsule remains upright in world Y. Yaw and nonphysical parents with positive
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
64 controllers and 2,048 total bodies. Dynamic bodies can obstruct movement; there is
no mass-based character pushing mechanic. Moving kinematic obstacles use Rapier's
contact/friction behavior, rather than an authored platform attachment system.

## Static collision meshes

Use `Collider.shape = "trimesh"`, a **fixed** rigid body, and
`engine.trimesh_collider@1` (`TriMeshCollider`):

```json
{
  "vertices": [[0, 0, -3], [8, 4, -3], [0, 0, 3], [8, 4, 3]],
  "triangles": [[0, 2, 1], [1, 2, 3]]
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
