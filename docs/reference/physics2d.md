# Dedicated 2D physics

Project builds enable 2D physics by default. A 3D-only project can exclude its
compiler dependencies with the [physics selection setting](../architecture/build-identities.md#omit-2d-physics-from-a-3d-game).

Install `engine_physics2d::Physics2dPlugin` in a game factory to simulate XY rigid
bodies. `Physics2dTypesPlugin` registers the same authoring schemas and ownership
checks without a solver. The system is named `physics2d.step` and uses the engine's
fixed 60 Hz tick. This is Rapier **2D**, not a constrained 3D simulation.

For opt-in completed solver points, normals, measured normal impulses and reliable
lifetime-aware notifications, see [structured contacts](physics-contacts.md).

For queued forces, torque, center/off-center impulses, velocity and wake controls
on ordinary dynamic bodies, see [shared body controls](body-controls.md).
Configure damping, axis locks, sleep and CCD through optional
[body motion settings](body-motion-settings.md).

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
- `polygon`: `vertices` contains 3–32 counter-clockwise, strictly convex local XY
  points. Transform scale multiplies the original points without replacing their
  order or computing a convex hull. Both local and scaled vertices are bounded
  to ±1,000 and each edge must be at least 0.001 units long. Repeated, collinear,
  concave and crossing edges are rejected.
- `compound`: `parts` contains 1–16 convex children in authored order. The owner
  requires equal XY scale so rotated children never introduce shear. Each child
  has `shape`, optional `translation: [0,0]` and `rotation: 0` radians. Local
  translations are bounded to ±1,000, rotations to ±TAU, and final child extents
  to ±1,000 world meters relative to the body origin. Nested compounds are rejected.

Primitive colliders require empty `vertices` and `parts`; polygons require empty
`parts`, and compounds require empty top-level `vertices`. Empty arrays are omitted
from serialization so old primitive JSON retains its existing fields. Convex child
geometry uses an explicit `kind` tag: `box` with full `size: [width,height]`,
`circle` with `diameter`, `capsule` with full `size` including caps, or `polygon`
with `vertices`. Primitive child sizes are 0.001–1,000 before and after scaling.
Parts share their owning collider's sensor, material and masks. Concave objects
must be explicitly assembled from convex parts; overlapping parts count their
mass independently.

```json
{
  "engine.collider2d@1": {
    "shape": "compound",
    "parts": [
      {"shape": {"kind": "box", "size": [2, 0.5]}, "translation": [0, -0.5]},
      {"shape": {"kind": "circle", "diameter": 0.5}, "translation": [0.75, 0]}
    ]
  }
}
```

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

These velocity controls apply to ordinary bodies. Platformer and top-down motor
actors own their body's measured velocity: control their motor instead. For
top-down restart/respawn, follow the [pose-and-stop recipe](top-down2d.md#restarting-or-respawning-an-actor)
before the physics step; zeroing the body velocity directly is not a supported reset.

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
instead of `set_velocity`. Off-center impulses and joints use the explicit
contracts in [2D mechanisms](joints2d.md).

An authored pose change teleports the body. A kinematic body's velocity is then
integrated by Rapier and can push dynamic bodies. Shape, mass, filtering
or authority changes replace the backend allocation while retaining the supplied
linear/angular velocities. [Material-only edits](physics-materials.md) update in
place, including legacy friction/restitution fields. Unchanged configuration retains
contact/sleeping state. Rebuilding a collider discards its old backend contact and
sensor pairs, including at zero time; the new allocation discovers pairs on its
next physics step.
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

An optional `shapes` array has the same row-major length as `cells`; `null` keeps
the full/empty legacy cell. A nonnull entry requires that cell to be solid and
selects either `{"kind":"polygon","vertices":[...]}` or
`{"kind":"one_way_top"}`. Tile polygons contain 3–8 strictly convex CCW points
in normalized cell coordinates: X from 0 to 1, Y from -1 to 0. They retain their
authored order and must also pass polygon bounds after cell and transform scaling.
A rising-right triangular slope is `[[0,-1],[1,-1],[1,0]]`.

One-way tops merge with adjacent one-way tops in the same row. They keep full
rectangular geometry for dynamic bodies, events, rays and public shape queries;
only character motor sweeps apply one-way/drop-through policy. Maps containing
one-way tops must remain world-upright. Character support records the tile entity
and stable first-cell/run coordinates, so dropping through one surface does not
disable other floors on the same map. See [character platforms](platforms2d.md).
The tile ignore clears once the capsule's head passes below that run's top plane
or the capsule leaves its horizontal span. It does not wait for the bottom of the
full tile volume: ordinary one-way filtering already admits characters below the
top, allowing jumps back onto upper surfaces from closely spaced lower tiers.

Each axis is 1–128 cells; a grid has at most 4,096 cells, with exact array length
and at least one solid. Total declared cells across a scene are capped at 16,384.
Cell dimensions are 0.01–100 local meters; each resulting grid extent must be
0.001–100,000 world meters. Empty grids should remove their physical entity rather
than allocate an empty collider. Tile/config edits rebuild collision before the
next solver step. Changes after that step fail consistency validation, including
checkpoint restore. No streaming, concave tile decomposition or terrain meshing
is implied by this component. [Named level maps](tilesets.md) project these exact
shapes through guarded preparation rather than separate collision authoring.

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

`ray_intersects(world, &RayQuery2d)` returns a boolean with the same admission,
filters and solid-origin geometry as `ray_cast`, stopping at the first hit. Use
it for occlusion when no nearest-hit receipt is needed. It reads completed poses
directly, including reconciled zero-time edits, without rebuilding a broad phase.

`RayQuery2d` accepts `origin`, `direction`, `max_distance`, `include_sensors`,
`memberships`, `filter` and up to 64 `excluded_entities`. Sensors are excluded by
default; exclusions must name existing entities. Origin/distance are bounded to
100,000 meters and zero/nonfinite/overflowing direction magnitudes are rejected.

`shape_cast(world, &ShapeCastQuery2d)` sweeps a fixed-orientation convex shape and
returns `Option<ShapeHit2d>`. `query: ShapeQuery2d` contains explicit `shape`
(the same tagged convex contract used by compound children), world `position`,
Z `rotation` radians and `filter: QueryFilter2d`. The cast adds `direction` and
`max_distance`; direction is normalized and distance is in world meters. Results
include the hit entity, `distance`, world `point` on the collider, `query_point`
on the cast shape, outward collider `normal` and `started_overlapping`. Touching
or penetrating at the start returns distance zero, including when moving away or
casting zero distance. Equal-distance ties use UUID order. Unsupported geometry
or a nonconvergent cast returns an error instead of an unreliable hit.

`overlap(world, &OverlapQuery2d)` accepts the same `query` plus `limit: 1..256`
(default 64). Its `OverlapResult2d` contains sorted `entity_ids`, `total_matches`
and `truncated`. A compound contributes one entity even when multiple parts touch.
Both functions exclude sensors by default and apply the same mutual membership/
filter masks and 64-existing-entity exclusion bound as rays. World positions are
bounded to ±100,000, rotations to ±TAU, and geometry uses the explicit convex
dimension/vertex limits above. Queries never rebuild a pipeline, run a solver
step or change the complete checkpoint. One-way policy is specific to characters
and does not remove physical geometry from these queries.

```rust,ignore
let hit = shape_cast(world, &ShapeCastQuery2d {
    query: ShapeQuery2d {
        shape: ConvexShape2d::Circle { diameter: 0.2 },
        position: muzzle,
        filter: QueryFilter2d {
            excluded_entities: vec![player_id.into()],
            ..Default::default()
        },
        ..Default::default()
    },
    direction: aim,
    max_distance: 12.0,
})?;
```

The private registered `engine.physics2d.state@1` resource serializes Rapier's
bodies, colliders, islands, broad/narrow phase, contact solver data and handles using
Postcard in a versioned base64 envelope. Rapier marks only reconstructible pipeline
workspaces as nonserialized. The encoded backend is capped at 16 MiB; the engine's
ordinary 8 MiB save-envelope limit still applies. Restore checks backend/version,
body/collider membership, unique handles, centered collider poses, shapes,
materials/filtering, velocities, hierarchy correspondence, settings and contact
pair caches before replacing the live world. Character/controller/motor and tile
configuration are also matched to backend correspondence; shape tampering, wrong
kinematic authority or mismatched observed motor state is rejected. Registered
[2D joints](joints2d.md) retain complete solver state; unsupported joint membership
and soft bodies are rejected. Corrupt or inconsistent state leaves the current engine intact.

## Verification and dependency scope

Rapier2d 0.36.0 is a pinned vendored dependency; Parry2d 0.31.1 remains pinned in
the registry lockfile. Both use
`serde-serialize` and `enhanced-determinism`. The latter enables Simba `libm_force`
and scalar/libm math in glamx. Engine-side transform math also uses the workspace's
pinned scalar/libm glam. `Rot2` construction and angle extraction call Simba's
`ComplexField`/`RealField` methods, not host `f32` transcendental functions.
The 2D controller has a narrowly patched unsigned slope inclination; see
[`ENGINE-PATCH.md`](../../crates/vendor/rapier2d-0.36.0/ENGINE-PATCH.md) for archive
checksum, source provenance and the failing/passing mirrored-slope regression.
The 2D joint angular-error path is also pinned to the deterministic scalar math
path, with its own native/Wasm mechanism evidence. The subsystem does not admit
triangle meshes. Extending its shape or joint set requires a fresh math-path audit
and exact cross-target evidence.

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
Additional workloads compare convex polygon/compound collisions, all four cast
shape kinds, exact hit witnesses, initial overlap and unchanged checkpoints after
queries. They include explicit tile surfaces and complete joint continuation.
It retains both full outputs and a compact report in `target/physics2d-conformance`.
This is concrete same-build evidence, not a universal determinism guarantee.

To prepare a lab scene without writing persistent project state:

```sh
cargo run -p engine_physics2d --example physics2d_demo -- --scene
```

Publish that draft through guarded `Project` authoring operations, adding sprite
assets and a camera as needed. The generator intentionally does not write files or
bypass the project journal. Native checks do not establish browser rendering.

## Explicit kinematic targets

Ordinary kinematic bodies support the shared [kinematic command queue](kinematic-commands.md)
for one-step world-pose movement, fixed-orientation collider sweeps and teleport.
Commands are saved, incarnation-pinned
and report actual solver motion. They hold at the endpoint after one accepted step;
existing character and marked platform movement retain exclusive authority.

Use [body motion tests](motion-tests.md) to predict travel with an existing body's
admitted collider from a hypothetical world pose without stepping or mutating state.
