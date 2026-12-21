# Swept trigger observations

`engine_core::swept_triggers` detects fast crossings between consecutive sampled
transforms, including targets that move. It is an opt-in collider-free primitive:
no physics response, renderer dependency or game-specific trigger policy. Existing
[tracked overlaps](spatial-overlaps.md) still provide discrete enter/exit membership.

## Install and register

Install `SpatialVolumePlugin`, then `SweptTriggerPlugin` with an ordinary gameplay
system ordered after the movement or physics it observes:

```rust
use engine_core::SystemDescriptor;
use engine_core::spatial_volumes::SpatialVolumePlugin;
use engine_core::swept_triggers::SweptTriggerPlugin;

builder.add_plugin(SpatialVolumePlugin)?;
builder.add_plugin(SweptTriggerPlugin::new(
    SystemDescriptor::new("app.swept_triggers").after("app.movement"),
))?;
```

Subscribe before a sample can produce events, then register a source query:

```rust
use engine_core::spatial::{SpatialDimensions, SpatialFilter};
use engine_core::swept_triggers::{SweptTriggerEvent, SweptTriggerQuery, SweptTriggerShape};

let owner = world.entity_lifetime(source_uuid).ok_or("missing source")?;
let reader = world.subscribe_messages::<SweptTriggerEvent>(None)?;
let watch = world.watch_swept_trigger(
    &owner,
    SpatialDimensions::Xyz,
    SweptTriggerQuery {
        offset: [0.; 3],
        shape: SweptTriggerShape::Capsule { radius: 0.25, half_height: 0.75 },
    },
    SpatialFilter { layers: 2, active_only: true },
)?;
```

A source needs a live entity, not a `SpatialVolume`. Queries are spheres or upright
Y capsules; capsule `half_height` measures the central segment's half-length,
excluding the rounded ends. Offset, radius and half-height are source-local.
Composed transforms require nonzero uniform orthogonal scale; capsules must remain
upright. Targets use authored `SpatialVolume` spheres or affine boxes, including
valid shear. XY uses the XY projection with planar frames; XYZ uses all axes.
All scene volumes are validated in every requested dimension before filtering.
Self is excluded. Layer masks and `active_only` select targets; inherited inactive
sources never produce hits. Visibility is independent.

## Interval and delivery contract

Each successful sample compares saved and current geometry. Both endpoints move
linearly over the interval; relative motion supplies the exact bounded shape
intersection. Swept AABBs prune candidates but never establish hits. There are no
fixed temporal substeps that could skip a thin target. Boundaries include tangency.

`SweptTriggerEvent` carries the watch, source/target incarnations, successful
`sample_sequence`, `enter_fraction`, `exit_fraction`, `started_inside`,
`ended_inside` and `sampled_only`. Fractions lie in `[0,1]` between the preceding
and current samples. A fast passage can have both flags false and an interior
entry/exit interval. Persistent overlap emits a new interval on every sample;
this API is not a once-only enter/exit stream. Consumers choose hit policy.

Registration and discontinuities observe only the current endpoint. An overlapping
endpoint reports `[1,1]`, `started_inside=false`, `ended_inside=true` and
`sampled_only=true`. Changed source/target geometry, linear frame, incarnation,
activation or filter breaks the historical bridge. Rotation and scale sweeps are
not supported; neither are curved trajectories or motion between unobserved
substeps. Floating-point feature frames too degenerate to solve safely reject
explicitly instead of silently approximating a hit. Extreme transformed geometry
also rejects if it exceeds the bounded numeric representation.

Events sort by watch serial then target UUID. They use the typed
`engine.swept_trigger_events@1` next-boundary channel, never the diagnostic ring.
They become readable on a later accepted boundary, not later in the sampling
step. Readers have independent saved cursors. Retained lifetimes are provenance;
check the current incarnation before applying gameplay effects to an entity.

Global pause freezes sampling; pending messages may still become readable at an
accepted paused boundary. Zero-time edits do not sample. Descriptors cannot set
a processing domain, input context or activation owner. Isolated previews omit
the gameplay sampler.

## Teleports, changes and cancellation

Call `reset_swept_trigger(watch)` when teleporting that source. For a target
teleport, call `reset_swept_trigger_history()` to invalidate every source/target
interval. Both operations are checkpointed and affect the next real sample.
The transient `mark_presentation_discontinuity` API does not reset these histories.
A translation edit without an explicit reset is intentionally treated as motion.

`update_swept_trigger_query` saves the new query and requests an endpoint reset.
`update_swept_trigger_filter` changes the next sample's filter; changed filters
cannot bridge old history. Controls reject foreign-scene, unknown or pending-cancel
IDs. Store watch IDs in checkpointed application state for continued control.

`cancel_swept_trigger` marks removal at the next successful sample. Expired source
incarnations also remove their watches; UUID reuse does not adopt old watches.
Cancellation never retracts already queued hits and does not synthesize exit
events. Keep a reader alive long enough to receive historical deliveries.

## Bounds, failure and saves

Limits are 64 watches, 4,096 targets per dimension, 262,144 matching pair scans,
4,096 exact narrowphase calls and 128 events per sample. Saved sampler state is
bounded to 4 MiB; ordinary message-channel retention and payload bounds also apply.
Use masks and fewer watches to keep work bounded. These are work limits, not
wall-time guarantees.

The sampler stages complete target/source histories and the entire event batch
before publication. Geometry, work, event, byte or channel overflow leaves its
prior baseline and channel unchanged; no partial result is published. A missing
subscriber is an error when a hit needs publication. Earlier writes by other
systems and the accepted boundary are not rolled back; a system error follows
the ordinary runtime quarantine contract.

`engine.swept_triggers@1` saves queries, filters, incarnations, pending resets and
cancellation, serials and sampled source/target geometry. The message channel
saves pending events and readers. Restore validates historical geometry and event
bounds without resampling the live world. In particular, a save after a translation
edit preserves the older sample, so the next step detects the same crossing after
load. Derived broadphase work is not saved. Discovery exposes these limits through
the resource's `swept_trigger_contract` descriptor when the plugin is installed.

## Repeatable verification

```sh
cargo test -p engine_core --lib swept_geometry --locked
cargo test -p engine_core --test swept_triggers --test swept_triggers_fixture --locked
node scripts/check-entity-lifecycle.mjs NEW_DIRECTORY --swept-triggers
```

The small fixture checks thin-target crossings, relative motion, resets, pause,
incarnation changes and exact saved continuation in native and Node-Wasm. Focused
negative tests cover geometric near misses, invalid saves and atomic capacity
failure. The helper reuses the SDK target and requires at least 12 GiB free; it
creates no game or private compiler cache. This is simulation evidence, not GPU,
browser-device or performance evidence. See the [acceptance record](../evidence/swept-triggers-acceptance.json).
