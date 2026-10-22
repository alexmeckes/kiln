# Procedural triangle geometry

`engine.procedural_mesh@1` is a generic, component-owned triangle mesh. Registering
an `EngineBuilder` installs the component. It requires `engine.transform3d@1` and
owns its entity's geometry exclusively: do not combine it with `engine.mesh@1`,
`engine.shape@1`, sprites, tilemaps, terrain, skin or morph weights. Material, hierarchy, presentation
visibility and distance LOD remain the normal shared contracts.

The component contains explicit local-space vertices and triangle indices:

```json
{
  "vertices": [
    {"position": [0,0,0], "normal": [0,0,1], "uv": [0,0]},
    {"position": [1,0,0], "normal": [0,0,1], "uv": [1,0]},
    {"position": [0,1,0], "normal": [0,0,1], "uv": [0,1]}
  ],
  "indices": [0,1,2]
}
```

Normals are explicit unit vectors (squared length within 0.001 of one). Positions
and UVs must be finite and bounded to ±1,000,000. Indices are in range, form
complete triangles, and every triangle has squared cross-product area above
`1e-24`. Vertex seams require duplicated vertices. Normals are not automatically
recomputed. Only UV0 is supplied; selecting UV1 for a mapped material is rejected.

A mesh admits 3–65,536 vertices and 1–65,536 triangles. The complete scene admits
128 owners, 262,144 vertices and 786,432 indices, including inactive owners.
Identical content can share a device buffer, but each owner counts toward scene
admission. These bounds also apply to direct renderer presentation input.

Game systems use `ProceduralMesh` and `ProceduralVertex`. Construct a complete
replacement and publish through `EngineWorld::insert`, or use
`ProceduralMesh::replace(vertices, indices)` on the existing component. `replace`
validates before assigning, so an invalid replacement leaves that value intact.
The ordinary accepted-boundary scene validator checks aggregate scene budgets;
use the engine's candidate editing/deferred publication APIs when coordinating
multiple edits. Low-level mutable access has the engine's ordinary trusted-system
validation semantics. There is no immediate device write API.

Complete vertex/index data is ordinary scene/checkpoint state. Restore validates
it without rerunning generation callbacks. Renderer caches are transient and
content-addressed; a changed mesh replaces its derived buffer on the next draw,
and removed content is evicted. Rendering reads sampled data and never changes
simulation state. The shared instanced geometry path supplies material programs,
color, directional/local shadow passes and transparency. Bounds read current
vertices. Picking intersects current triangles even before the first draw or
after an update, rather than using a bounding box or stale cached geometry.

This primitive does not create collision, skinning, mesh simplification, automatic
normals or background mesh jobs. A game owns geometry generation and any separate
physics representation. See `scripts/fixtures/procedural-triangle.scene.json` for
a small scene and `crates/engine_core/tests/procedural_geometry.rs` for runtime
replacement and checkpoint examples.

Run `node crates/engine_core/examples/verify_procedural_geometry.mjs` for the
complete native/Wasm runtime replacement and checkpoint continuation comparison.

`capabilities_json().procedural_geometry` reports per-mesh/scene bounds, current
cached content/vertex/index counts and GPU buffer bytes. These are transient
presentation observations.
