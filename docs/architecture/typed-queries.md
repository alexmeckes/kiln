# Typed component queries

`engine_core::typed_queries::TypedQuery` selects components through Bevy's
archetype query cache and visits matching rows in stable UUID order. It does not
scan the engine's complete UUID map. Retain a query between calls to reuse its
compiled selection and entity scratch capacity. Compiled state, scratch storage,
and work counters never enter checkpoints.

Scheduled callbacks use `world.for_each_cached_typed::<Q, F>(callback)` or
`world.for_each_cached_typed_changed::<Q, F>(cursor, callback)`. These methods
are available on both `EngineWorld` and checked `SystemWorld`, so ordinary
function-pointer systems need no captured query object or saved query resource.
Each world retains at most 64 distinct data/filter type combinations, shared
between trusted and checked systems. A new combination after that limit returns
an explicit error; existing plans continue working. Permissions are checked before
a checked caller changes the cache, even when another system warmed that plan.
Errors returned by row callbacks retain the compiled plan and scratch capacity.
The shared plans contain no journal cursors or consumer baselines.

```rust,ignore
builder.add_checked_system(
    SystemDescriptor::new("game.move")
        .writes("engine.transform3d@1")
        .reads("game.velocity@1"),
    |world, tick| {
        world.for_each_cached_typed::<(Write<Transform>, Read<Velocity>), ()>(
            |id, (transform, velocity)| {
                transform.translation[0] += velocity.x * tick.dt;
                Ok(())
            },
        )?;
        Ok(())
    },
)?;
```

```rust,ignore
use engine_core::typed_queries::{TypedQuery, Read, Write, OptionalRead, Exclude};
let mut moving = TypedQuery::<
    (Write<Transform>, Read<Velocity>, OptionalRead<SpeedBoost>),
    Exclude<Sleeping>,
>::new();
let report = moving.for_each(world, |id, (transform, velocity, boost)| {
    transform.translation[0] += velocity.x * boost.map_or(1., |b| b.multiplier);
    Ok(())
})?;
```

`Read<T>` and `Write<T>` require a component. `OptionalRead<T>` and
`OptionalWrite<T>` return `Option` without requiring membership. All-optional
queries intentionally match every current entity. `Exclude<T>` checks absence;
exclusion changes are selection changes. Data and exclusions accept individual
markers and tuples of up to four terms; nested tuples are supported with a total
limit of 16 component terms. Every component must be registered with the selected
application. Duplicate read access is permitted; duplicate data access involving
a writer returns an error before Bevy creates a query. An excluded writer simply
cannot match. The API is sealed and exposes no raw ECS references or entity IDs.

Callbacks receive one row's Rust references. They cannot retain references across
rows or mutate world structure while borrowing a row. They can collect a separate
`EntityBatch`, then queue it after the query finishes through the ordinary deferred
command API. Enqueueing retains its next-boundary lifetime and atomicity rules.
There is no immediate structural mutation during iteration.

Each present writable component records conservative mutable access and
invalidates its hierarchy lane before the callback receives its reference. An
absent optional writer creates no record. A callback returning an error keeps
prior writes, including that row's conservative records; a failed scheduled
system uses the existing quarantine contract. Query reads do not serialize
components or construct scene projections.

`for_each_changed(world, "consumer", callback)` reads an explicitly registered
change-journal cursor. `for_each_after(world, &observation, callback)` instead uses
an externally retained `ChangeObservation` and its reset guard. Both return a
`QueryReport` containing `through_revision`. The caller explicitly acknowledges
that boundary with `acknowledge_changes`; query execution never advances a cursor.
Each consumer chooses its own baseline and acknowledgment policy. Named cursors
are checkpoint state, so independent readers and exact saved continuation retain
their original positions. The query itself must remain outside saved resources.

Changed-only selection considers additions, conservative complete replacements,
and writes/additions/removals of any data or exclusion component. It deduplicates
changed UUIDs, verifies current incarnations, tests current query membership, and
visits live matching rows in UUID order. Removed entities, lost required components,
and newly excluded rows have no current row to borrow: consumers tracking removals
must also inspect the underlying journal events. Optional/exclusion membership
changes can produce rows even when no required component was written. Query writes
occur after the returned acknowledgment boundary and are visible to later reads.

Journal overflow, missing cursors, exhaustion and external reset observations
return errors rather than silently dropping work. Rebuild a complete consumer
baseline, then explicitly resynchronize that consumer. External observations are
local to their source runtime, following the change-tracking contract; do not
transplant them between independent worlds.

The compiled query binds both the engine's source identity and Bevy WorldId. It
rebuilds across independent worlds, restored worlds and atomic structural batches
that replace the ECS inside an otherwise unchanged `EngineWorld`. Ordinary new
archetypes are discovered by Bevy without rebuilding the query. Private stable
UUID presentation on ECS entities is reconstructed from authored entities and is
not a registered component or saved authority.

Checked systems use `SystemWorld::for_each_typed` and
`SystemWorld::for_each_typed_changed`. All data terms, including absent optional
components and exclusions, resolve permissions through their registered Rust
`TypeId`; writers require declared writes, readers/exclusions require reads or
writes. Changed-only access also requires read permission for
`engine.change_tracking@1`. Invalid query declarations and denied accesses latch
the checked system's violation even when the callback ignores the returned error.
Execution remains serial.

`QueryReport` contains `candidates_visited`, `rows_visited`, `cache_rebuilds`, and
an optional `through_revision`. Full selection counts entities in matching
archetypes; changed selection counts distinct live changed candidates, including
ones rejected by current membership. It does not count a complete UUID scan:
there is none. Sorting costs `O(m log m)` for selected candidates; rows are then
accessed through Bevy's constant-time entity lookup. Scratch entity capacity is
retained and UUID strings are borrowed rather than cloned per boundary. These
counters are work diagnostics, not measured wall-time or allocation claims.

Focused verification: `cargo test -p engine_core --test typed_queries --locked`.

The [combined acceptance record](../evidence/typed-queries-acceptance.json) includes queued
structural changes and exact JSON/native-Wasm continuation. The release
`query_bench` example repeats work/allocation checks; see the
[measurement scope](../history/performance.md#typed-component-selection--2026-10-21).
