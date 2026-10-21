# Collider-free spatial point queries

`engine_core::spatial` provides a shared XY/XYZ point index without physics or
colliders. Install `SpatialPlugin` and author `engine.spatial_anchor@1`:

```json
{"offset": [0, 0, 0], "layers": 1}
```

The anchor's point is its local offset transformed by the owner's complete world
matrix, including parent rotation and scale. Missing local transforms are identity.
Layers are application-defined `u32` bits; matching requires at least one overlapping
bit. Zero matches no layer. These are point queries: sprite bounds, visual meshes,
collider shapes and body radii do not expand the point.

At the chosen producer or consumer boundary, sample an immutable index:

```rust
use engine_core::spatial::{SpatialDimensions, SpatialFilter, SpatialIndex};

let index = SpatialIndex::sample(world, SpatialDimensions::Xy)?;
let nearby = index.radius([2., 3., 0.], 10., SpatialFilter::default(), 128)?;
let nearest = index.nearest([2., 3., 0.], 10., SpatialFilter::default(), 4)?;
let inside = index.aabb([-5., -5., 0.], [5., 5., 0.],
    SpatialFilter::default(), 128)?;
```

Sampling is a complete rebuild, with one hierarchy/activation evaluation per
registered anchor. It builds a deterministic median-split bounding volume tree;
queries prune subtrees outside the requested volume. The tree has one node per
point and logarithmic recursion depth. This is a bounded acceleration structure,
not an incremental refresh mechanism. No automatic system samples it, and the
application explicitly chooses whether to read positions before or after movement.

The index borrows `EngineWorld` immutably. Rust prevents mutating, stepping,
restoring or replacing that world while the index is used. Sampling from an edited
candidate or restored engine creates an independent observation; an index into the
original engine remains an observation of that original engine. The scene ID and
tick are available for diagnostics, but a tick alone does not identify zero-time
edits. Each hit carries the scene ID plus the owner's UUID and incarnation.
Retained hits become historical observations after the borrow ends; compare their
scene ID and incarnation with `scene_id`/`entity_lifetime` before interpreting them
as live targets. UUID reuse does not revive an old owner.

The index is transient, has no checkpoint representation and is not registered as
a resource. Rebuild it after restore or world travel. Authored anchors and entity
incarnations use ordinary scene/checkpoint persistence. Its derived storage never
adds a second source of simulation authority, and sampling does not change saves.

The default filter excludes entities disabled through inherited activation. Set
`active_only: false` to include them; visibility is independent. XY ignores Z for
distance, AABB containment and pruning, but all supplied coordinates must still be
finite. Radius and AABB boundaries are inclusive. Radius/nearest results sort by
squared distance, then canonical UUID; AABB results sort by UUID and carry zero
distance. Distance arithmetic uses `f64` on finite `f32` coordinates to avoid
overflow when subtracting or squaring large coordinates. Transformed points that
overflow `f32` fail sampling. No coordinate-to-integer cell cast can alias large
positive and negative positions.

There are at most 4096 indexed entries and 512 returned hits. Every query requires
an explicit result limit/count in `1..=512`. Radius and AABB queries fail if all
matches do not fit; they never silently truncate. Nearest intentionally returns up
to the requested count inside its finite nonnegative search radius, with bounded
temporary result storage. All queries may inspect the full index in the worst
case; nearest queries do not promise a constant-time lookup. Invalid coordinates,
reversed AABB bounds, negative/nonfinite radii and invalid capacities reject.

Run the focused checks with:

```sh
cargo test -p engine_core --test spatial --locked
```

Tests cover composed offsets, XY/XYZ separation, hierarchy movement/reparenting,
same-UUID recreation, masks, inherited activation, UUID ties, full-range query
arithmetic, explicit overflow, invalid transformed positions and checkpoint rebuild.
