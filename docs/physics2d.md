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

There is one collider per entity and at most 2,048 bodies. Primitive colliders are
centered; the authored tile compound below uses a top-left grid origin. Supported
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
hidden command queue. Angular velocity can be set directly. Characters use the motor described below
instead of `set_velocity`. Off-center impulses, joints and arbitrary polygon
colliders are not implemented in this subsystem.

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

## Kinematic characters

`engine.character_controller2d@1` and `engine.character_motor2d@1` provide reusable
capsule movement within `physics2d.step`. A character requires a `kinematic` body
with `lock_rotation: true`, a nonsensor `capsule` collider and an upright world
Y axis. Put animated/flipped visuals beneath the physical entity; rotating the
physical capsule is rejected. At most 64 characters can coexist.

```json
{
  "engine.character_controller2d@1": {
    "max_speed": 12,
    "jump_speed": 7,
    "gravity": 20,
    "max_fall_speed": 50,
    "max_slope_angle": 0.7853981633974483,
    "step_height": 0.3,
    "ground_snap": 0.15,
    "skin_width": 0.02
  },
  "engine.character_motor2d@1": {
    "desired_velocity": 0,
    "jump": false,
    "vertical_velocity": 0,
    "grounded": false,
    "ground_normal": [0, 0],
    "applied_velocity": [0, 0]
  }
}
```

All shown fields have defaults. Games write `CharacterMotor2d.desired_velocity`
(world X meters/second, clamped to `max_speed`), `jump` and `drop_through` before
`physics2d.step`.
The other fields are checkpointed observed outputs. Jump is a consumed one-tick
request, including unsuccessful requests while airborne. Games own button edges,
buffering and cooldowns; writing a held jump every tick deliberately requests
another jump whenever support is available.

The controller applies its own downward gravity, independent of
`Physics2dSettings.gravity` and `RigidBody2d.gravity_scale`. Grounded means a
walkable supporting normal within `max_slope_angle`, never a wall. Airborne ground
normal is zero. `applied_velocity` is resolved world displacement divided by the
fixed tick duration, including stepping/snap and explicit platform carry. The underlying body is a
position-based kinematic allocation, while ordinary kinematic bodies retain
velocity-based behavior. The body component publishes Rapier's measured velocity.

Rapier sweeps handle walls, ceilings, sliding and small fixed-obstacle steps;
collision filters remain mutual and sensors never block movement. Upward motion
cancels ground snap; ceilings cancel positive vertical velocity. Fresh support
cancels downward velocity, avoiding numerical stalls on flat floors. Characters
are processed in stable UUID order and later sweeps see earlier resolved poses.
Explicit [character platforms](platforms2d.md) add top-only landing, drop-through
requests and translating carry with inspectable support UUIDs and displacement.
Coyote time, wall jumps, arbitrary up vectors and mass-aware character push
impulses are not provided. Sensor events keep their completed-overlap
contract, so a thin trigger crossed between endpoints is not guaranteed to fire.

Controller bounds are speed/jump 0–100, gravity/fall speed 0.01–100, slope 0–1.5
radians, step/snap 0–2 meters and skin 0.001–0.2 meters. Skin must also fit within a
quarter capsule diameter; step height cannot exceed half capsule height. Motor
velocities are finite within ±1,000. In-tick invalid motor/config edits return an
error before entering Rapier; normal quarantine semantics still apply. Events are
`physics2d.character.jumped` and `physics2d.character.landed` with the character UUID.

## Authored tile collision

`TileCollider2d` (`engine.tile_collider2d@1`) replaces the primitive box shape on a
fixed body with a deterministic compound of solid rectangles. It is independent
of visual tilemaps: games may use the same data to author both, but visual tile
indices do not silently become collision. The entity still requires
`engine.rigid_body2d@1` with `kind: "fixed"` and `engine.collider2d@1` with
`shape: "box"`; material, sensor and collision masks come from that collider.

```json
{
  "engine.tile_collider2d@1": {
    "size": [4, 2],
    "cell_size": [1, 1],
    "cells": [false, false, false, true, true, true, true, true]
  }
}
```

Cells are row-major with row zero at the top. The entity's local origin is the
grid's top-left corner, cells extend right (+X) and down (-Y), and transform XY
scale multiplies cell dimensions. Ordinary planar rotation and supported
nonphysical parents remain available. Adjacent solids in each row merge into one
horizontal box; row/run order is stable. The entire grid has one body/collider and
one entity UUID for ray hits and contact/sensor events, not a UUID per cell.

Each axis is 1–128 cells; a grid has at most 4,096 cells, with exact array length
and at least one solid. Total declared cells across a scene are capped at 16,384.
Cell dimensions are 0.01–100 local meters; each resulting grid extent must be
0.001–100,000 world meters. Empty grids should remove their physical entity rather
than allocate an empty collider. Slopes can use rotated primitive boxes; solid
tiles themselves are rectangular. Tile/config edits rebuild collision before the
next solver step. Changes after that step fail consistency validation, including
checkpoint restore. No streaming, terrain meshing or arbitrary polygon tile
shapes are implied by this component.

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
pair caches before replacing the live world. Character/controller/motor and tile
configuration are also matched to backend correspondence; shape tampering, wrong
kinematic authority or mismatched observed motor state is rejected. Unsupported backend joints and soft
bodies are rejected. Corrupt or inconsistent state leaves the current engine intact.

## Verification and dependency scope

Rapier2d 0.36.0 is a pinned vendored dependency; Parry2d 0.31.1 remains pinned in
the registry lockfile. Both use
`serde-serialize` and `enhanced-determinism`. The latter enables Simba `libm_force`
and scalar/libm math in glamx. Engine-side transform math also uses the workspace's
pinned scalar/libm glam. `Rot2` construction and angle extraction call Simba's
`ComplexField`/`RealField` methods, not host `f32` transcendental functions.
The 2D controller has a narrowly patched unsigned slope inclination; see
[`ENGINE-PATCH.md`](../crates/vendor/rapier2d-0.36.0/ENGINE-PATCH.md) for archive
checksum, source provenance and the failing/passing mirrored-slope regression.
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
A second full-state workload covers a character, authored tile compound, non-axis
steep slope, jump/movement inputs, walls and exact restored continuation to tick480.
It retains both full outputs and a compact report in `target/physics2d-conformance`.
This is concrete same-build evidence, not a universal determinism guarantee.

To prepare a lab scene without writing persistent project state:

```sh
cargo run -p engine_physics2d --example physics2d_demo -- --scene
```

Publish that draft through guarded `Project` authoring operations, adding sprite
assets and a camera as needed. The generator intentionally does not write files or
bypass the project journal. Native checks do not establish browser rendering.
