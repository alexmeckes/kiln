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

`SpatialIndex::sample` remains a complete point/tree rebuild. Composed transforms
and activation use the world's shared derived hierarchy cache. Sampling builds a
deterministic median-split bounding volume tree; queries prune subtrees outside
the requested volume. The tree has one node per point and logarithmic recursion
depth. No automatic system samples it, and the application explicitly chooses
whether to read positions before or after movement.

For repeated boundaries, install `ChangeTrackingPlugin` and retain a caller-owned
`RetainedSpatialIndex`. Retained mode returns an explicit error when change
tracking is absent; the complete rebuild API does not require the journal.

```rust
use engine_core::spatial::{RetainedSpatialIndex, SpatialDimensions, SpatialFilter};

let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xy);
// Keep cache across boundaries. This view borrows both cache and world.
let index = cache.sample(world)?;
let nearby = index.radius([2., 3., 0.], 10., SpatialFilter::default(), 128)?;
let work = index.refresh_stats();
```

Only `sample` exposes query methods: the retained cache itself cannot query an
old boundary. The returned `SpatialIndex` borrows both the cache and the world,
preventing another sample, cache replacement, world mutation, stepping or restore
while that observation is used. Drop the view before advancing either. An unchanged
boundary recomputes no points or BVH bounds and does not clone the entries/tree.
Unrelated component/resource records also leave point data untouched. Relevant
journal records are deduplicated by UUID; transform invalidations update anchors
in the affected subtree, including inherited changes through non-anchor ancestors.
Activation writes and reparenting refresh inherited activation for their current
descendants. Changed anchors sample their final offset/layers and owner incarnation.

For movement without membership changes, refresh stages only affected entries,
then refits their BVH nodes and the union of their ancestors in place. It does not
repartition the tree, so extensive accumulated movement may reduce pruning quality;
query results remain exact. Anchor additions/removals rebuild the bounded tree
while retaining unaffected sampled points. Removing and recreating the same UUID
updates its incarnation even when its point is unchanged. All fallible point reads
complete before publication: invalid offsets, transforms or transformed overflow
return an error with no view, preserving the previous cache and journal cursor for
a retry after correction. A failed sample never exposes stale query data.

The retained cache owns a host-local source token, journal observation and derived
point/tree data. Independent world instances are distinct sources even when scene
UUID, tick, reset epoch and journal revision match. First sampling, a different
source, presentation reset or lost journal history requires a complete baseline.
Journal overflow explicitly reports `SpatialRebuildReason::JournalOverflow`; it
never applies partial history. Restore and edited candidates have independent
source tokens, so using the cache with either automatically rebuilds. No cache,
source token, refresh counter or BVH topology enters snapshots/checkpoints.
Successful replacement of the private change journal or entity-incarnation
resource also resets external observations, even if its revision is unchanged.
Rejected replacements retain the previous observation marker and cache baseline.

`index.refresh_stats()` reports work at that sampling boundary:
`journal_records`, `points_recomputed`, `activations_refreshed`, `nodes_refit`,
`tree_rebuilt` and optional `full_rebuild` reason (`InitialSample`, `SourceChanged`,
`Reset`, `JournalOverflow`). These transient diagnostics permit repeatable work
comparisons without timing assertions. Structural membership rebuilds set
`tree_rebuilt` but do not set a complete-baseline reason. They need only recompute
new/dirty points, while a complete baseline recomputes every registered anchor.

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
a resource. Resample after restore or world travel; retained caches detect the
source change automatically. Authored anchors and entity incarnations use ordinary
scene/checkpoint persistence. Its derived storage never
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
cargo test -p engine_core --test spatial --test retained_spatial --locked
```

Tests cover composed offsets, XY/XYZ separation, hierarchy movement/reparenting,
same-UUID recreation, masks, inherited activation, UUID ties, full-range query
arithmetic, explicit overflow, invalid transformed positions and checkpoint rebuild.

Retained tests additionally compare incremental results with full rebuilds across
XY/XYZ dimensions, masks, inherited activation, repeated large movement, reparenting,
membership changes and same-UUID replacement. They verify stationary/sparse work
counts, transactional retry after invalid pending points, journal-overflow baseline,
independent source identity, presentation reset and restore/candidate isolation.
The compile-fail API example verifies the immutable view blocks world mutation.

## Collider-free volume queries

For circle/sphere and transformed box overlap, use the separate opt-in
[spatial volume index](spatial-volumes.md). Point indexes retain their existing
semantics; adding volume shapes does not turn point hits into collider queries.
