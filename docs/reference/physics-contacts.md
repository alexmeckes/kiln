# Structured physics contacts

Install `engine_physics::PhysicsContactsPlugin` after `PhysicsPlugin`, or
`engine_physics2d::Physics2dContactsPlugin` after `Physics2dPlugin`, in the selected
application factory. These optional plugins sample completed rigid-body solver
contacts. Their default is frame-only observation; stock applications do not
install them automatically. They do not add game damage, sound or effects rules.

```rust
use engine_core::contact_observations::{inspect_contacts, ContactEvent3d};
use engine_physics::{PhysicsPlugin, PhysicsContactsPlugin};

builder.add_plugin(PhysicsPlugin)?;
builder.add_plugin(PhysicsContactsPlugin { notifications: true })?;
// Subscribe in startup, or an accepted edit, before the first contact sample.
let reader = world.subscribe_messages::<ContactEvent3d>(None)?;
// In a consumer system after physics.contacts.observe:
let frame = inspect_contacts::<3>(world)?;
// In a later accepted boundary, read and explicitly acknowledge notices:
let notices = world.read_messages::<ContactEvent3d>(reader, 128)?;
if let Some(last) = notices.last() {
    world.acknowledge_messages::<ContactEvent3d>(reader, last.sequence)?;
}
```

The snippets show separate factory, startup and consumer contexts. Persist the
subscription ID in a registered game resource. For XY physics use
`inspect_contacts::<2>`, `ContactEvent2d` and `physics2d.contacts.observe`.
A same-tick frame consumer orders itself after the observation system. Order
message readers before that observation system so they can acknowledge previous
deliveries before the next batch needs capacity. Commands which affect the solver
belong before `physics.step` / `physics2d.step`.

## Measurements

`ContactFrame` contains a monotonic `sample_sequence` and canonical UUID-sorted
pairs. Each endpoint is an `EntityLifetime` (UUID plus incarnation). All points
are `[f32; 3]`; XY observations have exactly zero Z regardless of sprite depth.

- `normal` is the solver normal oriented from the canonical first endpoint
  toward the second. It is not a direction of impulse applied to the first body.
- `first_point` and `second_point` are retained geometric witnesses transformed
  by the completed collider and subshape poses, without contact skin. They are
  not solver center-of-mass anchors or exact time-of-impact positions.
- `separation` is the projection of second minus first witness onto that normal,
  in meters. Positive speculative separation is permitted. The solver normal
  itself belongs to its solved contact plane; rotating bodies need not have an
  exact newly recomputed geometric normal at the completed pose.
- `normal_impulse` is `Some` only with an enabled, awake dynamic participant and
  a manifold configured for rigid impulse solving. It is the pinned solver's
  step-accumulated normal impulse, including warm-start impulses reapplied in
  solver substeps. It is not peak force, impact energy or just the last substep.
  Sleeping contacts return `None`, not a fresh copy of an old cached impulse;
  a body that falls asleep on this step can conservatively omit its last value.
- `total_normal_impulse` sums available point magnitudes, not vectors. If any
  point is unavailable, the total is `None`. Zero means measured zero.
- `manifold`/`contact` are frame-local ordinals, not persistent contact IDs.
  Optional subshape IDs describe unmerged solver manifolds. The 3D solver can
  merge compound contacts; those witnesses remain valid, but subshape provenance
  is `None` because the merged point cannot reliably identify its original part.

This observes solid solver contacts, including compound shapes. Sensors use
separate intersection/trigger APIs. Swept character motion continues to use its
movement receipts; a controller sweep need not create a solver contact. These
frames do not reconstruct transient contacts absent from the completed solver
state, and they do not expose friction impulses or exact collision time.

## Delivery, lifetimes and restoration

Every successful positive-time gameplay sample replaces the complete frame.
Initialization, zero-time edits, pause and restore do not sample or refresh it.
The counter is local observation history, independent of world/domain clocks.
A deleted or teleported endpoint can therefore remain in historical observations
until the next gameplay sample. Compare its lifetime with `world.entity_lifetime`
before treating it as live. A replacement with the same UUID is a different pair.

With `notifications: true`, `engine.physics.contact_events@1` or
`engine.physics2d.contact_events@1` publishes typed `Begin`, `Persist`, and `End`
notices for next-boundary delivery. End notices precede current-pair notices;
within each group pairs are in canonical order. Every sampled current pair emits
one notice. An end carries the last sampled representative and its older
`contact_sequence`, not a new impact. A representative is the point with greatest
available normal impulse (stable ordinal order breaks ties).

Readers have independent retained cursors. Pending notices can deliver while
paused although sampling is frozen. Subscribe before sampling and acknowledge
regularly: no active subscriber or a full channel rejects publication. Frame-only
mode needs no subscriptions. Neither mode uses the diagnostic event ring.

Frames, historical lifetimes, pending notices and subscriber cursors are saved
alongside the complete existing solver checkpoint. Restore validates bounds and
history without querying live geometry. It must preserve stale-but-valid frames,
including deleted endpoints and pending lifetime replacement notices.

## Bounds and failure

Each dimension admits 64 pairs, 512 total points and 32 points per pair. Numeric
measurements must be finite and within ±1e9; impulses are nonnegative. Typed
channels retain at most 128 messages. At most 64 exits plus 64 current notices
fit in an otherwise empty channel; unacknowledged earlier messages also count.

The complete frame and notice batch are validated before either publishes.
Overflow never truncates contacts or advances a partial baseline. A failed
sampling callback quarantines the runtime under the ordinary system-error
contract; it does not roll back a solver step that has already completed. Fix
capacity/reader policy and resume from a valid earlier checkpoint.

## Repeatable verification

```sh
CARGO_BUILD_JOBS=2 cargo test -p engine_core --test contact_observations --locked
CARGO_BUILD_JOBS=2 cargo test -p engine_runtime --test it --locked -- physics_contacts::
node crates/engine_runtime/examples/verify_physics_contacts.mjs NEW_OUTPUT_DIRECTORY
```

The small shared fixture checks independent floor witnesses and normal direction,
reversed UUID ordering, offset compound shapes, solver clustering, sleeping
impulse availability, sensor exclusion, independent readers, pause, teleport,
same-UUID destruction/replacement, pending events and full saved continuation.
Native debug and release Node-Wasm outputs compare complete snapshots and solver
checkpoints. It uses the SDK's existing `target`, requires 12 GiB free, and writes
compressed evidence to a fresh output directory. It creates no game or private
Cargo cache. This is CPU simulation evidence, not a GPU or device acceptance test.

Recorded validation and artifact hashes: [contact acceptance](../evidence/physics-contacts-acceptance.json).
