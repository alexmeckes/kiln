# Tracked collider-free spatial overlaps

`engine_core::spatial_overlaps` adds opt-in enter/exit tracking to exact
[spatial volume](spatial-volumes.md) geometry. It has no collider, physics,
renderer or example-game dependency. Watches are runtime registrations owned by
one entity incarnation; they are not authored components or automatic gameplay.

Install `SpatialVolumePlugin`, then install `SpatialOverlapPlugin` with an
explicitly ordered ordinary gameplay system descriptor:

```rust
use engine_core::{EngineBuilder, SystemDescriptor};
use engine_core::spatial_overlaps::SpatialOverlapPlugin;
use engine_core::spatial_volumes::SpatialVolumePlugin;

fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_plugin(SpatialVolumePlugin)?;
    // The application also registers these movement and consumer systems.
    builder.add_plugin(SpatialOverlapPlugin::new(
        SystemDescriptor::new("app.overlaps")
            .after("app.movement")
            .before("app.overlap_consumer"),
    ))?;
    Ok(())
}
```

The application chooses the observation boundary. Order it after movement or
physics systems whose completed transforms it should observe. Every watcher in
one sample observes the same immutable world; later systems cannot affect that
sample. The descriptor cannot specify a time domain, activation owner or input
context. Global gameplay pause freezes sampling and membership; zero-time edits
do not sample. Isolated authoring previews strip the gameplay system and never
produce transitions. Existing pending messages can still become deliverable at
an accepted paused boundary, following the ordinary message contract.

## Registration and current membership

Subscribe to the typed channel before the first nonempty sample:

```rust
use engine_core::spatial::{SpatialDimensions, SpatialFilter};
use engine_core::spatial_overlaps::SpatialOverlapEvent;

// Within an application callback, using its current world and source UUID:
let owner = world.entity_lifetime(source_uuid).ok_or("missing source")?;
let reader = world.subscribe_messages::<SpatialOverlapEvent>(None)?;
let watch = world.watch_spatial_overlaps(
    &owner, SpatialDimensions::Xyz,
    SpatialFilter { layers: 2, active_only: true }, 64,
)?;
let members = world.spatial_overlap_members(watch)?;
assert!(members.is_empty()); // Registration has not sampled yet.
```

The source must currently own a `SpatialVolume`. Its complete transformed shape,
including affine box shear, supplies the query. Self is excluded before applying
the result bound. Source layer bits do not gate the query. Target layers match
any overlapping filter bit; zero matches nothing. `active_only` controls target
activation only. An inherited inactive source always samples empty membership,
even when the filter includes inactive targets. Visibility remains independent.
XY and XYZ retain the existing volume geometry, frame validation and inclusive
boundary rules. These are discrete overlap observations, not swept crossings,
contact points, collision response or physics sensors. For fast relative-motion
crossings, use the separate [swept trigger plugin](swept-triggers.md).

Membership starts empty. `spatial_overlap_members(watch)` borrows the last
completed sampled, UUID-sorted `&[EntityLifetime]`. It is historical between
samples: a removed target can remain there until the next successful sample.
Check `world.entity_lifetime` before using a retained member as a live target.
Mutation of the returned slice is impossible. `update_spatial_overlap_filter`
changes the requested filter for the next sample and preserves the prior
baseline until then. A pending-cancel watch rejects filter edits.

The copyable `SpatialOverlapId` contains the scene UUID and a monotonic serial.
Controls reject IDs from another scene; serials never recycle. Store the ID in
typed checkpointed application state when it must survive continuation. A saved
ID works after restoring its original scene. Do not transplant IDs into an
independently constructed runtime, including another runtime of the same scene;
scene identity does not promise runtime-instance isolation.

## Transitions, lifetime and cancellation

`SpatialOverlapEvent` implements `messages::Message` under
`engine.spatial_overlap_events@1`. It contains `watch`, `owner`, `target`,
`kind` (`enter` or `exit`) and `sample_sequence`. The sequence counts successful
samples that began with at least one watch. It is a monotonic observation counter,
not a tick, elapsed time or a dormancy-rebased clock. Events sort by watch serial;
within each watch exits precede enters, with canonical target UUID order in each
group. Unchanged members produce no event.

Membership compares complete incarnations. Deleting and recreating an overlapping
target at the same UUID produces an exit for the old generation and an enter for
the new one. Target deletion, layer/filter changes, source-volume removal and
inherited activation changes produce the corresponding exits at the next sample.
Removing only the source volume leaves the watch registered and empty; restoring
the component can produce fresh enters.

An expired source incarnation terminates the watch. Same-UUID recreation never
adopts it. `cancel_spatial_overlap(watch)` explicitly requests the same terminal
behavior; it returns true while the watch exists, including repeated requests,
and false for an unknown or foreign-scene ID. Cancellation is checkpointed.
Membership stays readable until the next successful sample emits final exits
and removes the watch. Afterwards the membership accessor returns an error.

Transitions use the existing typed **next-boundary** message channel. A later
system in the sampling step cannot read that step's transitions. Each reader has
an independent cursor, acknowledgements, pauses and optional lifetime owner.
Keep a reader alive through cancellation and terminal delivery. In particular,
a reader owned only by the disappearing source can expire before its final
exits are published. Publication with no subscribers is an explicit error;
there is no silent transition discard. Paused subscribers retain backlog.

Event owner/target lifetimes are provenance rather than enforced live bindings.
An already queued enter may arrive after source or target deletion, followed by
its exit. A consumer must compare current lifetimes before acting on a live
entity. The diagnostic event ring is never used for transition delivery.

## Bounds and atomic failure

There are at most 64 watches, 512 members per watch and 4096 members across the
complete baseline. Each registration explicitly chooses a limit in `1..=512`.
Each whole sample can produce at most 128 transitions. Channel retention is also
128 messages, with the existing 64-reader, 4 KiB payload and 512 KiB channel
bounds. Thus an initial sample entering 129 targets fails even with a 512-member
limit; a large later churn or cancellation can also exceed the sample bound.
Use narrower masks and spatial scopes to keep complete transitions bounded.

All shape sampling, exact overlap queries, membership differences, terminal
removals and complete next-baseline validation finish before publication. The
shared `publish_message_batch` stages the entire channel before committing it.
An invalid geometry, member/event overflow, slow-reader backlog, absent reader
or exhausted serial leaves the previous membership, sample sequence and channel
unchanged by the sampler. The step's earlier message-boundary advancement and
other systems' writes have already occurred; they are not rolled back. No partial
baseline or partial message prefix is published. Earlier systems' unrelated writes
are governed by the ordinary trusted-system contract:
a scheduled error quarantines the runtime rather than rolling back the step.

## Save, restore and previews

The scene resource `engine.spatial_overlaps@1` saves watch serials, sample
sequence, owners, dimensions, filters, limits, pending cancellation and current
membership. The typed channel saves pending deliveries, boundaries and every
reader's cursor/pause/owner. Restore validates bounded sorted unique membership,
self exclusion, canonical UUIDs, historical generations, watch serials and event
sample history without sampling geometry or replaying callbacks. Historical
expired lifetimes remain valid saved observations. Restoring an unchanged world
does not synthesize duplicate enters; the next real sample compares against the
saved baseline. Preview world validation retains these invariants even though
the gameplay sampling schedule is absent.

At most one transient immutable `SpatialVolumeIndex` is built for each used
dimension per sample. Each such index validates all scene volumes in that
dimension before applying watcher filters; an incompatible or invalid volume can
therefore reject sampling even when its layer would not match. Geometry, BVHs and
hierarchy caches never enter saves.
The point-anchor index remains a separate primitive. `SpatialVolumeIndex` also
offers `overlap_entity(&owner, filter, limit)` for explicit exact affine-shape
queries with self exclusion; that lower-level query does not gate the source by
activation and rejects a missing or expired source volume.

Focused checks:

```sh
cargo test -p engine_core --test spatial_overlaps --locked
cargo test -p engine_core --test spatial_volumes --locked
```

The [shared verifier](../../scripts/README.md) compares complete native/Node-Wasm
state at nine checkpoint phases with four restored continuation ticks each:

```sh
CARGO_BUILD_JOBS=2 node scripts/check-entity-lifecycle.mjs test-results/NEW-OVERLAPS --spatial-overlaps
```

See the [acceptance record](../evidence/spatial-overlaps-acceptance.json) for the tested build
and validation scope. The fixture adds no game project or private build cache.

## Deterministic parallel 3D spatial hashing (`SpatialHash3d`)

For high-count nonphysical proximity queries in 3D games (projectiles, AI target
selection, aura scans) without building full collider volumes, `engine_features`
exports `SpatialHash3d` (`crates/engine_features/src/spatial_hash3d.rs`)
alongside `SpatialHash2d` (`crates/engine_features/src/spatial_hash2d.rs`):

- **Construction and mutation**: `SpatialHash3d::new(cell_size)` validates a
  finite positive cell size; `insert(id, pos: [f32; 3], radius) -> bool` rejects
  non-finite positions or negative radii, `clear()` reuses allocated storage,
  and `len()`, `is_empty()`, and `cell_size()` inspect the grid.
- **Single queries**: `query_sphere(center, radius) -> Vec<u32>` and
  `query_aabb(min, max) -> Vec<u32>` return deduplicated, strictly ascending
  entity IDs; `query_nearest(center, max_radius) -> Option<(u32, f32)>` selects
  the closest matching entry with deterministic lowest-`id` tie-breaking.
- **Parallel batch queries**: `query_spheres_batch` and `query_nearest_batch`
  fan out across `engine_model::parallel` (sequential fallback on `wasm32`,
  zero `unsafe`) while producing bit-exact results identical to sequential loops
  on both native and `wasm32`.
