# 3D collision geometry and spatial queries

`PhysicsPlugin` supports box, sphere, capsule, fixed triangle mesh, convex hull and
compound collision. All geometry belongs to the engine. Renderer mesh selection
never silently changes a body's collision shape.

For opt-in completed solver points, normals, measured normal impulses and reliable
lifetime-aware notifications, see [structured contacts](physics-contacts.md).

For queued forces, torque, center/off-center impulses, velocity and wake controls
on ordinary dynamic bodies, see [shared body controls](body-controls.md).
Configure damping, axis locks, sleep and CCD through optional
[body motion settings](body-motion-settings.md).

## Authored geometry

`engine.collider@1` retains its existing `{shape, sensor}` format. Set `shape` to
`convex_hull` and add `engine.convex_collider@1` with `vertices`, or set it to
`compound` and add `engine.compound_collider@1` with `parts`. Exactly the selected
geometry component must be present. Existing triangle meshes retain their fixed
body restriction; hulls and compounds support fixed, kinematic and dynamic bodies.

A hull takes 4–64 unique finite local points within ±1000 meters and must have
nonzero 3D volume. Interior points are accepted; concavities become solid. There is
no implicit decomposition. Body scale is baked into its hull. A compound takes
1–16 convex parts, each with `translation`, a unit XYZW `rotation`, and `shape`:

```json
{
  "parts": [
    {
      "translation": [0, 1, 0],
      "rotation": [0, 0, 0, 1],
      "shape": {"kind": "box", "size": [2, 0.5, 1]}
    }
  ]
}
```

Part/query shape variants are `box` (`size`), `sphere` (`radius`), `capsule`
(`radius`, total `height`), and `hull` (`vertices`). Primitive dimensions are
0.001–1000 meters; capsule height must be at least twice its radius. Compounds
require positive uniform world scale to prevent rotated parts from shearing.
Each compound remains one physical body with one [physical material](physics-materials.md), sensor and group
policy; gaps remain empty and overlapping parts contribute to mass properties.
At most 32,768 authored hull points exist in one physics world, alongside the
existing body and triangle budgets.

Hull faces with more than four vertices (for example a coin's octagonal caps) generate
face contacts from four vertices spread around the face, so thin discs rest stably on
boxes, heightfields and triangle meshes, including across triangle seams. See the
vendored Parry patch in [crates/vendor/README.md](../../crates/vendor/README.md).

Optional `engine.collision_groups@1` contains unsigned 32-bit `memberships` and
`filter`. Both directions must match for collision: `(A.memberships & B.filter)`
and `(B.memberships & A.filter)` must be nonzero. Omission preserves all-enabled
legacy behavior. Changing shape, geometry or groups rebuilds that body's collider
and rebinds joints; compatible dynamic replacement preserves angular velocity.

## Read-only runtime queries

`filtered_ray_cast`, `shape_cast` and `overlap` inspect completed collider poses
in stable entity order. They scan collider links (linear in collider count) and
then run geometric tests; they do not use Rapier's broad phase. This also keeps
queries available immediately after admitted zero-time edits and restoration,
without advancing or rebuilding the solver.

`ray_intersects(world, &RayQuery3d)` shares the exact admission, filters and
solid-origin predicate of `filtered_ray_cast`, but returns a boolean and stops
at the first hit. It is suitable for occlusion and reads reconciled collider poses
without requiring another solver step or broad-phase update.

Prefer these filtered APIs for gameplay: sensors are excluded by default, and
`excluded_entities` should explicitly include the querying character when a
self-hit is unwanted. Collision group membership and filter masks are explicit.
The legacy `ray_cast` uses Rapier's query pipeline, includes sensors, has no
exclusion list/group filter and can report distance zero from inside the caster.
“Compatible” preserves that legacy behavior; it does not imply these safer
defaults. Query results are observations, not collision-event subscriptions.

The public Rust API exports `shape_cast`, `overlap`, and `filtered_ray_cast` with
named serializable request/result types:

- `ShapeQuery3d`: explicit `ConvexShape3d`, world `position`, fixed unit XYZW
  `rotation`, and `QueryFilter3d`.
- `ShapeCastQuery3d`: that query, nonzero `direction`, and `max_distance`.
- `OverlapQuery3d`: the query and result `limit` (1–256).
- `RayQuery3d`: origin, direction, distance and equivalent filter fields.

Queries inspect completed physics geometry, including tick zero. They do not
step, mutate caches, or change checkpoints. Zero-time authored kinematic pose
edits publish the body and collider pose immediately without advancing the
solver; saves preserve that pose. Movement submitted before a normal physics
step still uses the kinematic next-position path and produces velocity. Use the
filtered queries above for geometry after zero-time edits; the legacy `ray_cast`
broadphase catches up on the next solver step.

Directions normalize; distances are
world meters. Filters explicitly include sensors, membership/filter masks and at
most 64 existing entity UUID exclusions. Unknown exclusions fail in the new
APIs. Exclusions name individual entities, not descendants.

A shape hit reports the owning UUID, distance, world-space collider `point`,
world-space `query_point`, outward collider normal and `started_overlapping`.
Touching counts as overlap; initial overlap returns distance zero even when
moving away. Nearest equal-distance hits resolve by UUID. Overlaps return one
UUID per body, sorted by UUID, with `total_matches` and explicit `truncated`.
These free-shape casts keep the supplied orientation fixed. Bounds and
unsupported/nonconvergent geometry fail explicitly. Legacy `sphere_cast` remains
a compatible camera wrapper; legacy `ray_cast` retains its existing signature.

## Imported collider preparation

`engine collider --project ROOT --request request.json`, MCP `engine_collider`
and `POST /api/collider` share `Project::collider`. A current selected application
is required for manifest projects. Neither operation compiles, runs startup,
recovers writes nor modifies scenes.

First inspect `{action:"inspect", scene, asset_id}`. The response returns source
node/primitive identities, eligibility, source matrices, bounds, and the original
destination document revision/catalog. Then prepare:

```json
{
  "action": "prepare",
  "scene": "scenes/main.scene.json",
  "asset_id": "CONTENT_HASH_FROM_IMPORT",
  "entity_id": "EXISTING_BODY_UUID",
  "kind": "convex_hull",
  "primitives": [{"node": 0, "primitive": 0}],
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG"
}
```

Kinds are `convex_hull`, `compound` and `tri_mesh`. Select 1–16 distinct active,
unskinned, unmorphed and unanimated source primitives, at most 4096 vertices and
8192 triangles. Morph-bearing primitives are rejected even with zero weights. Cooking
bakes source node world matrices into collider-local points without normalization.
The destination entity's transform applies afterward. Hull cooking removes exact
duplicates and interior points; it never simplifies the hull beyond the 64-point
limit. Compound cooking makes one hull per selected source primitive. Triangle
cooking concatenates indexed triangles and requires a fixed destination body.
Degenerate triangles and unsupported selections fail; skinned/animated collision
requires explicitly prepared static source geometry.

The response includes `candidate_components` and exact `operations`. Submit those
operations using the returned original document/catalog guards through ordinary
`engine apply` or a project transaction. Preparation never silently refreshes
stale guards. Old incompatible geometry components are explicitly removed. The
candidate validates against the complete observed destination scene and selected
registry. Source content hashes are verified and immutable; cooked runtime
geometry is self-contained and has no hidden renderer or asset dependency.

## Verification

Run `cargo test -p engine_physics --test it --locked -- geometry_queries::`,
`cargo test -p engine_cli --test it --locked -- collider::`, then
`node crates/engine_physics/examples/verify_geometry_queries.mjs` for exact
native/Wasm geometry, snapshots and solver-checkpoint continuation. The fixture
is engine-only and contains no game rules. Retained evidence lives under
`target/geometry3d-conformance`; it does not establish GPU behavior, decomposition,
rotational casts or unlimited cooking capacity.

## Explicit kinematic targets

Ordinary kinematic bodies support the shared [kinematic command queue](kinematic-commands.md)
for one-step world-pose movement, fixed-orientation collider sweeps and teleport.
Commands are saved, incarnation-pinned
and report actual solver motion. They hold at the endpoint after one accepted step;
existing character and marked platform movement retain exclusive authority.

Use [body motion tests](motion-tests.md) to predict travel with an existing body's
admitted collider from a hypothetical world pose without stepping or mutating state.

For two explicit paths that also rotate, use [rotation-aware sweeps](rotation-sweeps.md).
They are a separate read-only pair query with conservative proximity/touch handling
and explicit work limits; they do not change this API's movement semantics.
