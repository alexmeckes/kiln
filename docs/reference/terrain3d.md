# 3D heightfield terrain

`engine.terrain@1` is an authored, bounded local XZ heightfield. It needs a
transform and owns its geometry. Core carries it to presentation; the renderer
never changes its source, simulation or collision when selecting detail. It may
be used without physics. A physical terrain uses the same component plus a fixed
`engine.rigid_body@1` and `engine.collider@1` with `shape: "heightfield"` and
`sensor: false`. There is no separate editable collision-height projection.

```json
{
  "samples": [5, 5],
  "size": [4, 4],
  "heights": [0,0,0,0,0, 0,0,0.5,0,0, 0,0.5,1,0.5,0, 0,0,0.5,0,0, 0,0,0,0,0],
  "layers": [{"color":[0.2,0.6,0.1],"roughness":0.8,"metallic":0}],
  "weights": [],
  "lod_distances": [15, 40]
}
```

`samples` is `[columns, rows]`, each within 3..129 with a power-of-two cell count.
Heights are row-major; columns advance+X and rows+Z. `size` is the local XZ extent,
within 0.1..1000. The grid is centered at the transform origin; heights are local Y
metres in [-1000,1000]. Complete scenes admit 16 terrain owners, each at full
resolution (266256 samples in all), including inactive terrain. Existing transform hierarchy validation applies;
physical world dimensions cannot exceed 100000. A physical terrain is fixed and
nonsensor. Meshes, shapes, sprites, tilemaps, skins, morphs and `engine.lod@1`
cannot share its geometry owner. Attach other geometry to separate entities.

## Materials

One to four PBR layers contain linear RGB [0,1], roughness [0.04,1] and
metallic [0,1]. An empty `weights` array selects layer 0. Otherwise it contains
one normalized four-lane vector per height sample; unused layer lanes are zero.
The admitted sum tolerance is 1e-5 and the producer normalizes that tolerance
before blending. Rust produces the weighted color/roughness/metallic; the GPU
interpolates them across the selected triangles. Normals derive from full-source
height gradients at every tier.

An optional ordinary material supplies a color tint, opacity, emissive and UV0
maps over the whole surface. Terrain layer roughness/metallic are authoritative
numeric factors; ordinary material roughness/metallic do not replace them. UV0
is the normalized XZ grid. All terrain maps must select UV0. The portable vertex
path reuses inactive skin and UV1 lanes for blended attributes, preserving the
WebGL2 sixteen-attribute limit. Terrain has no skin palette. Each layer optionally has `texture: {asset, meters_per_repeat, projection}`.
`asset` is an immutable PNG/JPEG hash, `meters_per_repeat` is 0.001..10000,
and `projection` is `xz` or `triplanar`. The shader multiplies linear layer color
by sampled sRGB color, using terrain-local metres. Triplanar weights follow the
absolute local normal. Texture alpha is ignored; roughness and metallic remain
numeric. These four layer textures use the portable program texture slots, so a
textured terrain cannot also own `engine.surface@1`. Sampling wraps with explicit
level zero; there is no layer normal/roughness texture or mip selection.

## Detail and geometry

`lod_distances` has zero, one or two increasing positive world distances, at most
1000000. They select cell strides 1, 2, 4. Each axis must contain enough cells for
the most distant tier. Distances are measured from camera to composed owner
origin, with the threshold belonging to the farther tier. Orthographic cameras
still use their eye position. Every tier retains every outer boundary height
sample; coarse cells fan from a source center sample. Neighbor tiles can select
different tiers without changing their shared authored edge. Their edge samples
and world positions must already match; terrain does not repair inconsistent
sources. Boundary normals use each tile's own height gradient, so authors should
also match edge slopes when they need seamless lighting.

Full detail uses the same diagonal and winding as Rapier heightfield triangles.
Collision always uses the full-resolution heightfield. Coarser interior geometry
can differ from collision; it does not change gameplay. Color, shadow and picking
use the same selected render tier. Picking returns the terrain entity UUID and
intersects actual triangles, never the bounding box. Source vertices remain
resident at every tier; LOD reduces triangles, not source vertex storage. Optional `lod_transition` (0..0.5, default 0) morphs through the last fraction of
each distance interval. A bounded triangle overlay reaches the exact coarser
planes, keeping outer edges fixed. Color, shadow and picking use the same morph.
Each transition mesh is limited to 524288 vertices. There is no automatic error
metric. Any cut cells force full detail to preserve their exact boundary.

`capabilities_json().terrain` reports the source hash, selected tier and morph amount and triangle
count of each draw. Caches retain the last admitted scene and at most one bounded
candidate. Invalid source admission preserves the previous terrain resources.
These receipts are renderer observations, not checkpoint state.

## Authoring and persistence

Use ordinary guarded `engine apply`/`engine transact` component operations.
Observe the document revision and validation catalog before replacing heights,
weights or other source fields; publish the complete component using those
original guards. Reuse the exact request ID and payload after an uncertain
outcome. Terrain source hashes cover the complete component, including materials
and LOD; render cache reuse never hides a source change. Inline sources travel
with scenes and exports; all layer textures are declared dependencies, including
dormant layers.

Physical source changes reconcile at zero delta time, rebuilding the fixed
backend shape without advancing the world clock. The complete solver save owns
its cached source and heightfield; restore checks it against the authored
component and reconstructed shape. Camera changes never rebuild the solver.
Exact checkpoints remain bound to their simulation build as usual.

## Deformation and cut cells

`TerrainDefinition::brushed(expected_hash, brushes)` prepares a complete source
candidate without writes. One to 32 local-XZ radial brushes raise or flatten
heights, or cut/fill cells. Heights retain the existing bounds; invalid brushes
or stale source hashes reject the entire candidate. `holes` is empty or contains
one boolean per cell, row-major; `true` removes both triangles from rendering,
picking and the Rapier heightfield. This is heightfield destruction, not caves,
overhangs, debris or fracture simulation.

Game plugins call `engine_features::terrain::deform` before `physics.step`.
The returned receipt records the original and resulting source hashes. Physical
shape reconciliation uses the new full-resolution source. Authored edits still
use guarded project operations. Streamed chunks also retain the edited page in
their owner's checkpoint state so eviction and return preserve the change.

## Immutable page streaming

The native desktop player supports the same guarded page admission through
bounded background workers; see [native delivery and cancellation](../architecture/resource-loading.md#native-terrain-and-tile-pages).
Rendering and collision publish from the same admitted candidate, and saved
terrain edits survive eviction and return. Required missing pages hold ticks;
the host does not synthesize boundary colliders or navigation meshes.

`engine.terrain_stream@1` owns an explicit map of signed `"x,z"` page coordinates
to immutable `terrain_page` hashes. It declares common samples, tile size, layers,
LOD settings, origin, optional focus entity, initial center, load/keep radii,
maximum residency and whether generated terrain has fixed physics. Its owner
must be an unparented identity transform without physical authority. Generated
children belong exclusively to this owner; game entities cannot parent to them.

A page is JSON `{format:"engine-terrain-page", version:1, samples, heights,
weights, holes}`. Import through the ordinary asset operation. Every declared
page, including dormant pages, validates against the manifest and exports with
its layer textures. Limits are four stream owners, 128 pages per owner, 2 MiB per
page, 16 resident chunks and 65536 reserved samples per owner, and 8 MiB of saved
page/cache/edit state. Load radius is 0..1; keep radius is load radius..4. Capacity
must cover the complete load square. Adjacent sources must match their own edges.

The focus selects the nearest tile center; without a focus, game code uses
`request_center`. Chebyshev distance and deterministic hysteresis select pages.
The existing `chunk_page_plan` / candidate / activation flow fetches missing
bytes, checks immutable hashes and the original simulation observation, and
admits the complete render/physics candidate. Browser simulation waits at this
boundary; failures retain the previous resident terrain. CLI scenarios use the
same admission. No partial chunk activation or unloaded-boundary collider is
invented. Edited pages survive unloading and exact save continuation.

Additive-layer page admission, exact saves and generated-child retirement are
covered by `scene_layers_terrain`. Network authority now exposes `page_plan` / `admit_pages` against the original
state hash and prepared-world epoch. The native service loads immutable project
assets before stepping or publishing destination views; missing pages freeze ticks
without consuming queued inputs. Invalid/stale delivery retains the prior state.
Private views publish generated terrain only when the source owner explicitly sets
`NetworkVisibility.streamed_children`; page bytes are not automatically public. There is no procedural infinite-world generator.

## Verification

```sh
cargo test -p engine_model --test it --locked -- terrain::
cargo test -p engine_physics --test it --locked -- terrain::
cargo test -p engine_physics --lib terrain_tests --locked
cargo test -p engine_cli --test it --locked -- terrain::
cargo test -p engine_render --lib --locked
cargo clippy -p engine_render --target wasm32-unknown-unknown --features webgl --locked -- -D warnings
node scripts/check-terrain.mjs test-results/terrain-acceptance
node scripts/check-terrain.mjs test-results/terrain-stream-acceptance --stream
```

The native/Wasm helper compares complete saves, collision continuation and
zero-time edits; it does not establish GPU behavior. After matching CLI/Wasm
builds, serve `scripts/serve-render-capabilities.py --port 4197 --web web` and open
`/terrain-capabilities.html?backend=webgpu`, then `?backend=webgl`. Check all three
detail tiers, layer blend on/off, geometric picking, unchanged simulation state
and malformed-source rejection. `/terrain-expansion.html?backend=webgpu` and
`?backend=webgl` additionally check layer textures/triplanar pixels, morph selection,
cut-cell picking, atomic page admission and save continuation. Retain actual
backend readouts and screenshots. Native/host checks alone are not GPU evidence.
