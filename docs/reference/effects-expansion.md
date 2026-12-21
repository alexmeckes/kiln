# Decals and particle interactions

These are reusable engine effects. Game policy still chooses when to spawn or
stop them. No effect changes gameplay RNG, collision shapes or physical impulses.
The base [particle contract](particles.md) still applies.

## Particle collisions

An optional `ParticleEmitter.collision` enables fixed-tick point sweeps:

```json
{
  "dimension": "xyz",
  "response": "bounce",
  "restitution": 0.7,
  "friction": 0.2,
  "max_hits": 4,
  "memberships": 4294967295,
  "filter": 4294967295
}
```

Use `xy` for Physics2dPlugin and `xyz` for PhysicsPlugin. The matching plugin
installs a read-only query adapter. Both plugin installation orders schedule
particles after completed physics. Sensors and the emitter's own collider are
excluded; masks and nearest-hit UUID ties follow the solver query contract.
XY queries project the sweep into XY while preserving the particle's Z motion.

Collision requires `space:"world"`. At most 512 reserved colliding particle
slots are admitted per world. Each live particle integrates constant acceleration
for 1/60 second and performs at most one point sweep. A bounce reflects incoming
normal velocity by restitution and scales tangential velocity by `1-friction`.
It discards the unused fraction of that tick's displacement and offsets the hit
point by 0.0001 world units along the surface normal. `kill`, a zero hit normal,
or reaching `max_hits` expires the particle. Hit limits are 1–16; restitution
and friction are 0–1. These are visual sparks/debris, not rigid bodies: particle
size is not a sweep radius, moving geometry is sampled at its completed pose,
and there is no continuous relative-motion or multihit solver within a tick.

`Particle.motion` stores position, velocity and hit count only for colliding
particles. Saves preserve these historical observations along with source identity,
clocks and birth samples. Admission checks finite position within ±100000, velocity
within ±10000, hit/age limits and exact newborn samples. It cannot authenticate
historical collision inputs. Noncolliding effects retain their analytic trajectory.
Pause freezes physical motion; a zero-time reconciliation does not resweep it.

## Sub-emitters

`sub_emitters` is an ordered list of at most two entries:

```json
[
  { "trigger": "collision", "target": "<emitter UUID>", "count": 4 },
  { "trigger": "death", "target": "<another emitter UUID>", "count": 2 }
]
```

Targets are explicit live entity references, remapped by prefab/world composition.
The graph must be acyclic, at most eight emitters deep, with counts 1–16. Death
means natural expiration or collision kill; a killed hit can trigger both entries.
Restart, despawn and capacity drops do not trigger death. Delivery follows stable
source UUID, particle serial and authored entry order **after all emitters update**.
The target captures its then-current frame at the event's world position and
admits the pending burst on its next particle update. This remains true regardless
of UUID ordering; no same-tick recursive update occurs.

Delivery resumes a paused target's particle clock just like `emit_particles`,
without enabling its continuous schedule. A full target pending queue drops that
request. Source `sub_emitted` and `sub_dropped` count accepted/dropped requested
births; the target's ordinary emitted/dropped counters subsequently report pool
admission. All queues and receipts survive saves. An invalid or missing target
is an admission error, not a silently ignored event.

Detached single-emitter previews explicitly reject collision or linked effects:
they cannot reproduce missing geometry or children. Use a complete scene fixture
for those effects. Candidate publication still uses the original project guards.

## Mesh particles and soft intersections

`mesh:"<GLB SHA256>"` replaces a particle quad with static imported geometry.
Up to 256 reserved mesh particles are supported, with at most 131072 drawn mesh
triangles per view. Skinning and morph target assets are rejected. The ordinary
particle size curve is uniform world scale, and spin is around world Z. Color and
opacity curves supply a numeric PBR material; embedded material textures are not
used. Atlas textures, additive mode and soft fading cannot accompany a mesh.
Dormant mesh assets participate in typed validation, browser admission/retention
and export. Derived render instances are never ECS entities or picking targets.

Billboard [trails](soft-trails.md), CPU particles and [compute GPU billboards](gpu-particles.md#depth-and-transparency) share
the same view-local packed-depth reconstruction. For billboards, `soft_distance` defaults to zero (ordinary depth testing). A
positive value up to 100 fades alpha with the view-depth gap to the nearest opaque
surface, measured in world metres. The renderer first draws the exact opaque
geometry into a separate 24-bit depth value packed in an RGBA8 target, then uses
that depth during the
normal sorted transparent pass. Masked materials retain their normal discard
behavior. Transparent meshes, sprites and decals do not contribute to soft depth.
The extra target participates in per-view allocation budgets; the extra opaque
pass runs only when a soft effect or another depth consumer needs it. Rendering never steps the effect.

## Surface decals

`engine.decal@1` requires a transform and an explicit static receiver:

```json
{
  "receiver": "<mesh, primitive or terrain UUID>",
  "texture": "<PNG/JPEG SHA256>",
  "size": [1.3, 1.3, 0.6],
  "color": [1, 1, 1, 1],
  "normal_cos": 0.2,
  "offset": 0.002
}
```

The transform defines a centered local projection box. Local XY maps to UV;
local +Z selects outward-facing triangles. `normal_cos` is the minimum dot
product between receiver geometric normal and that world projector direction.
The renderer clips receiver triangles against all six box planes, preserving
surface geometry and using the current sampled transforms. The small `offset`
displaces only the mark along world projector +Z to prevent depth fighting. A
shared displacement keeps neighboring clipped triangles joined.
Decals are unlit alpha marks, sorted with other transparent geometry; they do not
change picking, shadows, physics or authored receiver data.

Bounds: 64 authored decals, size 0.001–1000 per local axis, color/normal cosine
0–1, offset 0–0.01 world units, 131072 total receiver input triangles and 8192
clipped output triangles per view. Budgets reject a candidate rather than silently
truncate it. Receivers may translate/rotate; skinned or morphed geometry is not
supported. Terrain uses its currently selected render LOD. Parenting the projector
to the receiver makes the mark follow it; an unparented projector stays in world
space. Texture dependencies remain present while the decal is hidden.

Read [decal scratch and lookup](../history/decal-work.md) for the allocation-free clipping
scratch, shared receiver lookup and exact work-count regression checks.

## Verification

```sh
cargo test -p engine_features --test it --locked -- particles_expansion:: particles:: particles_shapes::
cargo test -p engine_physics -p engine_physics2d --test it --locked -- particle_collisions::
cargo test -p engine_model --test it --locked -- decals::
cargo test -p engine_render --features native --lib --test decal_work --locked -j2
cargo test -p engine_cli --test project_service decals_and_dormant_mesh_particles --locked
node scripts/check-particle-collisions.mjs NEW_DIRECTORY engine_physics
node scripts/check-particle-collisions.mjs ANOTHER_NEW_DIRECTORY engine_physics2d
```

The exact native/Wasm verifiers compare complete solver/particle checkpoints,
both plugin orders, impact children and continued saves. They use the SDK cache,
not a disposable game project. The read-only `scripts/serve-render-capabilities.py`
server exposes `/effects-expansion.html?backend=webgpu` (and `webgl`) for actual
GPU counterfactuals. Native shader translation does not establish browser pixels.

For collisions, child emitters, trails, decals and sequences in one isolated
experiment, use the [complete-scene effects preview](effects-preview.md).
