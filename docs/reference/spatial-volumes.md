# Collider-free spatial volume overlaps

`engine_core::spatial_volumes` supplies opt-in XY/XYZ shape overlaps without
physics, colliders, renderer dependencies or automatic sampling systems. Install
`SpatialVolumePlugin` to author `engine.spatial_volume@1`:

```json
{"offset":[0,0,0],"shape":{"kind":"sphere","radius":2},"layers":1}
```

A box uses `{"kind":"box","half_extents":[2,1,0.5]}`. Offset is local to the
owner; the complete composed hierarchy transforms it. Missing transforms are
identity. All coordinates must be finite. Sphere radii are nonnegative; box
half-extents must be strictly positive. The point-anchor API and its catalog
remain independent: a volume does not register or enlarge a spatial point.

```rust
use engine_core::spatial::{SpatialDimensions, SpatialFilter};
use engine_core::spatial_volumes::{SpatialVolumeIndex, SpatialVolumeQuery};

let index = SpatialVolumeIndex::sample(world, SpatialDimensions::Xyz)?;
let touching = index.overlap(
    &SpatialVolumeQuery::sphere([0., 2., 0.], 3.),
    SpatialFilter::default(), 128,
)?;
let boxes = index.overlap(
    &SpatialVolumeQuery::cuboid([0.; 3], [2., 1., 1.], [0., 0., 0., 1.]),
    SpatialFilter::default(), 128,
)?;
```

Queries use world-space centers, radii and half-extents. Their optional rotation
is a finite unit quaternion, normalized after admission within `1e-6` squared
length tolerance. The public `SpatialVolumeQuery` fields are `center`, `shape`
and `rotation`. Boundaries are inclusive; results sort by canonical UUID and
carry scene ID, owner UUID/incarnation and sampled world center. Results establish
overlap only: they do not provide contact points, penetration, sweep hits,
nearest-volume ordering or physical response. For saved membership and typed
enter/exit messages, install the separate [tracked overlap plugin](spatial-overlaps.md).
For fast relative-translation crossings, use [swept triggers](swept-triggers.md).

`index.overlap_entity(&owner_lifetime, filter, limit)` queries an existing
volume's exact sampled geometry, including composed affine box shear. It excludes
the source before counting the result limit. Missing/expired sources reject;
source layers and activation do not gate this explicit query, while the filter
still applies to targets. Tracked overlaps add their own source activation policy.

XY interprets spheres as circles and boxes as their first two local half-extents.
Z is ignored for overlap, including centers, but every supplied coordinate and
half-extent still validates. The composed X/Y basis must preserve the XY plane;
out-of-plane tilt rejects sampling. XYZ uses all three dimensions. A zero-radius
query is a point-containment query. Positive box half-extents and nonsingular
composed transforms are required; zero-thickness boxes are not admitted.

Boxes preserve their actual transformed half-edge vectors, including rotation,
nonuniform scale, reflection and composed shear. Ill-conditioned box frames reject
explicitly: the inverse of the normalized composed-axis matrix must have
Frobenius norm at most `1e4`. This complete-matrix bound catches combined XYZ
degeneracy as well as nearly parallel pairs, preventing lost dimensions in
closest-feature solves; axis scale magnitude alone does not reject.
Sphere/circle transforms instead
require equal axis lengths and orthogonal axes within relative `1e-6` tolerance
for floating-point hierarchy/quaternion roundoff. Their world radius is local
radius times the first composed axis length. Larger anisotropy/shear fails
sampling explicitly; the primitive does not silently turn spheres into ellipsoids.
The shared `world_matrix` and inherited-activation cache supply sampled frames.

A deterministic median-split BVH stores outward-rounded `f64` AABBs. These bounds
only prune candidates: an AABB intersection is never reported as exact shape
overlap. Sphere pairs use center distance. Sphere/box overlap searches the bounded
closest-feature systems of the actual affine box (9 combinations in XY, 27 in
XYZ). Box pairs use separating axes from both shapes' face normals and, in XYZ,
the nine edge crosses. Scalar `f64` distance/projection arithmetic avoids overflow
from subtracting or squaring finite `f32` scene coordinates; large positive and
negative positions cannot alias an integer grid cell. As with the rest of the
engine, floating-point boundary decisions use the shared native/Wasm code.

At most 4096 volumes and one BVH node per entry are retained. Every overlap query
requires a result limit in `1..=512`; if every match does not fit, it returns an
error without a partial result. Filters match any overlapping application-defined
layer bit, with zero matching nothing. The default excludes inherited inactive
owners; `active_only: false` includes them. Visibility is independent.

Sampling borrows `EngineWorld` immutably, preventing mutation, stepping or restore
while the view is used. It never changes checkpoints or installs simulation state.
Retained hit values become historical observations after this borrow ends; check
scene identity and current `entity_lifetime` before using them as live targets.
Same-UUID recreation does not revive an older incarnation.

For repeated boundaries, also install `ChangeTrackingPlugin` and retain a
caller-owned `RetainedSpatialVolumeIndex::new(dimensions)`. Only its `sample(world)`
method exposes a query view, borrowing both cache and world. Unchanged or unrelated
journal writes require no volume resampling or BVH refit. Relevant changes deduplicate
by UUID; hierarchy transform invalidations include descendants through non-volume
ancestors, while activation/reparenting refresh inherited active state. Movement
and shape edits stage changed entries and refit their ancestor bounds. Membership
changes rebuild the bounded tree while reusing unaffected entries. Repeated large
movement may degrade pruning without changing query semantics.

All fallible sampling completes before publishing cache entries or its journal
cursor. Invalid pending shapes/frames fail with no stale view; correct the world
and retry. Initial sampling, independent world/candidate/restore source, presentation
reset and journal overflow require complete baselines. Overflow never applies a
partial suffix. Cache identity, derived entries, BVH topology and work counters do
not enter checkpoints. Private journal/incarnation replacements invalidate external
observations through the existing world reset contract.

`refresh_stats()` exposes transient `journal_records`, `volumes_recomputed`,
`activations_refreshed`, `nodes_refit`, `tree_rebuilt` and `full_rebuild` diagnostics.
`SpatialVolumeRebuildReason` distinguishes `InitialSample`, `SourceChanged`, `Reset`
and `JournalOverflow`. The complete `SpatialVolumeIndex::sample` API remains
available without change tracking; retained sampling explicitly requires it.

Focused verification:

```sh
cargo test -p engine_core --test spatial_volumes --locked
```

Tests compare overlaps with independent brute-force references and cover exact
extent boundaries, rotated AABB false positives, affine boxes, XY/XYZ separation,
large finite coordinates, masks/activation, explicit overflow, invalid admission,
transactional cache retries, sparse work, UUID reuse, restore and lost history.

See the [combined acceptance record](../evidence/jobs-volumes-acceptance.json) for the tested
build, operation counts and exact native/Wasm continuation scope.
