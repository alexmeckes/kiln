# Dedicated 2D physics

Install `engine_physics2d::Physics2dPlugin` in a game factory to simulate XY rigid
bodies. `Physics2dTypesPlugin` registers the same authoring schemas and ownership
checks without a solver. The system is named `physics2d.step` and uses the engine's
fixed 60 Hz tick. This is Rapier **2D**, not a constrained 3D simulation.

## Authoring and coordinates

Sprites and physical bodies share `engine.transform3d@1`: X points right, Y points
up, rotation is about Z, and translation Z remains presentation depth. Bodies at
different rendering depths still collide in XY. The engine currently has no
separate `Transform2d` component. Use sprite `size: [1,1]` and a centered anchor
when transform scale should describe both the sprite and its centered collider;
other sprite sizes/anchors do not silently change collision geometry.

```json
{
  "engine.transform3d@1": {
    "translation": [0, 4, 2],
    "rotation": [0, 0, 0, 1],
    "scale": [0.8, 1.8, 1]
  },
  "engine.rigid_body2d@1": {
    "kind": "dynamic",
    "mass": 1,
    "velocity": [0, 0],
    "angular_velocity": 0,
    "gravity_scale": 1,
    "lock_rotation": true
  },
  "engine.collider2d@1": {
    "shape": "capsule",
    "sensor": false,
    "friction": 0.6,
    "restitution": 0,
    "memberships": 1,
    "filter": 4294967295
  }
}
```

Body kinds are `fixed`, `dynamic` and velocity-driven `kinematic`. The default is
`dynamic`. Fixed bodies require zero linear/angular velocity. Locked rotation
requires zero angular velocity. All omitted body/collider fields use the defaults
shown, except collider shape defaults to `box`, both collision masks default to
all bits, and `lock_rotation` defaults to false.

Collider dimensions come from positive world XY scale, in meters:

- `box`: full width and height.
- `circle`: diameter; X and Y must be equal.
- `capsule`: vertical capsule, full width and total height including both caps.
  Height must be at least width. A zero-length central segment is allowed.

Masks are unsigned 32-bit integers. A pair interacts only when both
`a.memberships & b.filter` and `b.memberships & a.filter` are nonzero. Zero disables
that side of the interaction. The same rule applies to sensor overlaps. Sensor,
kinematic and fixed combinations are enabled explicitly; sensor events describe
completed-tick overlaps, not guaranteed continuous trigger sweeps through thin
sensors. Dynamic bodies enable Rapier CCD; this does not change that event contract.

There is one centered collider per entity and at most 2,048 bodies. Supported
bounds are mass 0.001–100,000, velocity/angular velocity ±1,000, gravity scale ±10,
friction 0–10, restitution 0–1, world position ±100,000 and positive world scale
0.001–1,000. `engine.physics2d.settings@1` stores `gravity: [0,-9.81]`, with each
axis bounded to ±100. Settings are scene-local typed state.

## Controls and lifecycle

Write body configuration, velocity and transforms in a named system ordered
**before** `physics2d.step`. Afterward, `RigidBody2d.velocity` and
`angular_velocity` contain the solver's measured world-space motion. Game rules
may use normal typed insertion or these helpers:

```rust,ignore
use engine_physics2d::{apply_impulse, set_velocity};

set_velocity(world, player_id, [4.0, 0.0], 0.0)?;
apply_impulse(world, dynamic_crate_id, [0.0, 3.0])?;
```

`apply_impulse` changes center-of-mass linear velocity by impulse/mass, accepts
only dynamic bodies, and rejects results outside the component limits. It has no
hidden command queue. Angular velocity can be set directly; off-center impulses,
joints, polygon/tilemap collision and a platform-character controller are not
implemented in this subsystem.

An authored pose change teleports the body. A kinematic body's velocity is then
integrated by Rapier and can push dynamic bodies. Shape, mass, material, filtering
or authority changes replace the backend allocation while retaining the supplied
linear/angular velocities. Unchanged configuration retains contact/sleeping state.
Spawn, despawn, reparent and settings changes are reconciled before the solver step.
All these operations must be complete before `physics2d.step`: editing physical
state afterward fails the completed-world consistency check rather than creating
a checkpoint with stale backend geometry. Returned failures use the engine's
normal quarantine behavior; arbitrary game writes are not rolled back.

The plugin emits stable, ordered entity pairs using:

- `physics2d.collision.started` / `physics2d.collision.ended`
- `physics2d.sensor.entered` / `physics2d.sensor.exited`

The pair's lower UUID is `entity_id`, the other is `other_id`. Event history has
the core's 256-event bound. A contact disappearing because an entity despawned may
refer to that departed UUID in its exit event.

## Hierarchy and competing authority

A physical body may descend from nonphysical anchors with planar rotation,
positive uniform composed XY scale and no shear. Positive Z scale is independent.
The solver operates in world XY and exports local transforms through the current
parent. Cached world geometry prevents repeated hierarchy round trips from
drifting unchanged dimensions. Moving the parent is an explicit pose change.

Nested physical authorities are rejected, including mixed 2D/3D/legacy physical
ancestors and descendants. A body cannot also have a 3D collider/body, rig-joint
transform authority, or translation/rotation/scale timeline animation. Put animated
visuals below a physical root. Color/material animation does not claim transform
authority. Custom Rust systems remain trusted and must respect the named schedule.

## Queries and checkpoints

`ray_cast(world, &RayQuery2d)` returns `Option<RayHit2d>` with stable entity UUID,
world distance, point and normal. Direction is normalized. An origin inside a solid
shape returns distance zero. The nearest equal-distance tie resolves by UUID.
Queries work immediately after initialization and do not mutate the solver. They
read completed physics geometry; invoke after `physics2d.step` when querying the
result of controls made during that tick.

`RayQuery2d` accepts `origin`, `direction`, `max_distance`, `include_sensors`,
`memberships`, `filter` and up to 64 `excluded_entities`. Sensors are excluded by
default; exclusions must name existing entities. Origin/distance are bounded to
100,000 meters and zero/nonfinite/overflowing direction magnitudes are rejected.

The private registered `engine.physics2d.state@1` resource serializes Rapier's
bodies, colliders, islands, broad/narrow phase, contact solver data and handles using
Postcard in a versioned base64 envelope. Rapier marks only reconstructible pipeline
workspaces as nonserialized. The encoded backend is capped at 16 MiB; the engine's
ordinary 8 MiB save-envelope limit still applies. Restore checks backend/version,
body/collider membership, unique handles, centered collider poses, shapes,
materials/filtering, velocities, hierarchy correspondence, settings and contact
pair caches before replacing the live world. Unsupported backend joints and soft
bodies are rejected. Corrupt or inconsistent state leaves the current engine intact.

## Verification and dependency scope

Rapier2d 0.36.0 and Parry2d 0.31.1 are pinned registry dependencies with
`serde-serialize` and `enhanced-determinism`. The latter enables Simba `libm_force`
and scalar/libm math in glamx. Engine-side transform math also uses the workspace's
pinned scalar/libm glam. `Rot2` construction and angle extraction call Simba's
`ComplexField`/`RealField` methods, not host `f32` transcendental functions.
The vendored 3D mesh-normal/joint-limit patches are not silently reused here:
this 2D subsystem admits neither triangle meshes nor joints. Extending its shape
or joint set requires a fresh math-path audit and exact cross-target evidence.

```sh
cargo test -p engine_physics2d --locked
cargo clippy -p engine_physics2d --all-targets --locked -- -D warnings
node crates/engine_physics2d/examples/verify_physics2d.mjs
```

The conformance helper builds the same Rust workload natively and for Wasm, compares
entire parsed catalogs, snapshots and backend checkpoints at ticks 0, 1, 30, 83,
180 and 360, then compares exact restored continuation through tick 480. Its rotating
box, circle, capsule, moving platform and sensor exercise nontrivial contact state.
It retains both full outputs and a compact report in `target/physics2d-conformance`.
This is concrete same-build evidence, not a universal determinism guarantee.

To prepare a lab scene without writing persistent project state:

```sh
cargo run -p engine_physics2d --example physics2d_demo -- --scene
```

Publish that draft through guarded `Project` authoring operations, adding sprite
assets and a camera as needed. The generator intentionally does not write files or
bypass the project journal. Native checks do not establish browser rendering.
