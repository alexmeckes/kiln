# Incremental runtime change tracking

Install `engine_core::change_tracking::ChangeTrackingPlugin::default()` through
`EngineBuilder::add_plugin`. This adds a scene-scoped checkpoint resource, no game
rules or scheduled systems. Applications without the plugin keep their existing
catalog and resource set. Its configured capacity participates in catalog identity.

The journal records successful mutation paths directly. Reading changes never
serializes a component, resource value or complete scene. This differs from
`observe_query`/`query_changes`, whose explicit caller-owned observations compare
complete entity values. Use the journal when a consumer can update its own cached
selection or derived data incrementally; use runtime queries to establish its
initial baseline or explicitly rebuild after lost history.

```rust,ignore
use engine_core::change_tracking::{ChangeTrackingPlugin, ChangeReadError};
builder.add_plugin(ChangeTrackingPlugin::default())?;
// Establish a consumer baseline, then subscribe under the same world boundary.
world.subscribe_changes("game.selection")?;
let batch = world.read_change_cursor("game.selection")?;
for record in &batch.records {
    // Update the consumer's own cache using record.change and live typed reads.
}
world.acknowledge_changes("game.selection", batch.through_revision)?;
```

`change_revision()` and `changes_since(revision)` provide a caller-owned cursor
alternative. Prefer `observe_changes()` / `changes_after(&observation)` for
externally retained observations: the serializable `ChangeObservation` carries
scene identity and a host-local presentation reset epoch. It rejects a foreign
scene with `ForeignScene` and a different reset epoch with `ResetRequired`.
Restore, edited-candidate publication and explicit presentation reset require an
external consumer to rebuild its baseline and obtain a fresh observation. This
also rejects an old token after a checkpoint rewind reaches the same journal
revision through a different branch. The epoch is only an observation marker;
it never enters journal/checkpoint authority or changes simulation identity.
Successful `replace_resources` publication of the journal or entity-incarnation
resource also advances this marker; failed replacements leave it unchanged.
Every returned batch carries `scene_id`. Bare revisions are the lower-level API:
the caller must handle resets itself. Neither token form can be transplanted
between independent runtimes, including independent instances of the same scene.
Named cursors persist in the resource; reads do not advance them, and one
subscriber's acknowledgement does not change another's.
`unsubscribe_changes` releases a name. Acknowledgement rejects rewinds, future
revisions and a cursor whose required history has already been evicted.

Each `ChangeRecord` contains a strictly increasing revision, simulation tick,
optional UUID/incarnation and typed `ChangeKind`. Initial authored entities have
incarnation zero. Component additions, changes and removals identify the registered
component name. Entity addition/removal records retain their incarnation even
when the same UUID is recycled before another system runs. Historical removed
UUIDs are provenance, not live references. Entity replacement additionally emits
`EntityChanged`; parent edits emit `ParentChanged`. Resource changes carry the
registered resource name and no entity identity. Records describe invalidation,
not old/new values or one consolidated change per entity.

Existing `get_mut<T>` and `resource_mut<T>` return ordinary mutable references.
A successful request therefore conservatively records a change **before**
returning the reference, including an unused reference or a write that restores
the original value. Failed lookup records nothing. `insert` records addition or
replacement even for an equal value; removing an absent component is a no-op.
A canonical unchanged structural replacement and failed checked batch produce no
records. Complete changed structural replacements conservatively mark retained
components changed. No unchecked public ECS reference bypasses these paths.
Interior mutation through a user-defined shared reference remains trusted Rust
plugin behavior; such a component must request mutable access before changing
observable state.

Composed transform invalidation is separate from authored local writes. Editing,
adding or removing a Transform records `WorldTransformInvalidated` for the owner
and its current descendants. Parent edits invalidate the moved subtree. A child
whose world pose changes through an ancestor receives this derived record without
claiming that its own local Transform was written. Conservative invalidation is
also used when a world-preserving reparent retains the same final world pose.
Consumers read the final hierarchy and transform values at their scheduled
boundary. Other inherited semantics, such as activation, remain component changes
on their written owner; an active-only cache must reconsider its descendants. Repeated same-tick mutations remain ordered, including away-and-back
parent changes. Presentation discontinuity hints alone do not mutate simulation
transforms and do not create these records.

The resource retains at most **4,096 records**, **1 MiB of serialized record
metadata**, and **64 named cursors** (1–96 UTF-8 bytes per name). Use
`ChangeTrackingPlugin::with_capacity(n)` to set a smaller positive record count.
Journal bytes are accounted per metadata record; component/resource values never
enter the journal. Oldest records are evicted as either journal limit is reached;
slow readers do not pin storage or block writes. A registered name larger than
256 bytes cannot enter a record and deliberately forces resynchronization.

An evicted cursor returns
`ChangeReadError::ResyncRequired { oldest_available, current }`. Rebuild the
consumer's complete baseline against the current world, then call
`resync_change_cursor(name)` at that same boundary. This explicitly acknowledges
loss and moves only that cursor to the current revision. There is no silent
empty result or partial delivery. Revisions stop at the exact JSON integer bound;
exhaustion produces `RevisionExhausted` rather than wrapping. The journal's own
cursor/retention bookkeeping is not recursively journaled.

The private `engine.change_tracking@1` resource preserves revision, retained
records, byte accounting, eviction floor and named cursors in checkpoints.
Restore validates sequence continuity, bounds, UUID/incarnation provenance,
registered names and world clocks without replaying writes or startup. An
independent restored or edited candidate retains identical journal records and
named cursor positions. Named checkpoint-owned consumers therefore continue
exactly; external observations require a fresh baseline as described above.
Failed candidate edits leave the source journal untouched. Successful resource
replacement is journaled after its validation and publication. A rejected
replacement retains both resource values and the original journal.

Journaling does not serialize the world to discover edits. Existing engine
validation, structural preparation, snapshots and checkpoints still perform their
usual complete validation/encoding. Transform descendant discovery uses the
world's shared maintained hierarchy index at the mutation boundary. Derived
matrix and activation invalidation works independently of installing this journal;
see [shared hierarchy propagation](core-primitives.md#shared-hierarchy-propagation).
The journal is scene-local and must not be copied as session-scoped game progress.
Game-specific meanings, cache updates and subscriber lifecycle belong to plugins.

Focused verification is `cargo test -p engine_core --test change_tracking --locked`.
Tests cover typed membership, conservative access, ancestor invalidation, separate
readers, eviction/resync, external-cache invalidation after rewind/reset,
same-UUID reincarnation, saved continuation, atomic failed
publication, structural replacement, resource replacement, bounded saved metadata
and a counting serializer that proves journal reads and ordinary mutations do not
encode unrelated entities. Shared native/Wasm fixture coverage is recorded with
the other core data primitives; this API does not claim browser/GPU behavior.

## Typed changed-only consumers

[Typed queries](typed-queries.md) can read a named saved cursor and visit only its
currently matching live entities. The returned `through_revision` is the original
read boundary; explicitly acknowledge it after successful processing. Query writes
remain later records. For removals or lost membership, consume the journal events
as well because there is no live matching row to borrow. Compiled query plans are
transient and do not own or advance consumer cursors.
