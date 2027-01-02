# Checked system access

`EngineBuilder::add_checked_system` registers a serial callback that receives
`system_access::SystemWorld`, rather than unrestricted `EngineWorld`. Matching
`add_checked_startup_system` and `add_checked_reconcile_system` methods enforce
the same contract at startup and zero-time candidate reconciliation.

```rust
use engine_core::typed_queries::Write;
builder.add_checked_system(
    SystemDescriptor::new("game.move")
        .writes("engine.transform3d@1")
        .writes("game.stats@1"),
    |world, tick| {
        world.for_each_cached_typed::<Write<Transform>, ()>(|_, transform| {
            transform.translation[0] += tick.dt;
            Ok(())
        })?;
        world.resource_mut::<Stats>()?.unwrap().steps += 1;
        Ok(())
    },
)?;
```

Register `Stats` and its validator before building. Component/resource access
resolves the actual Rust type to its registered name. Writes also permit reads.
Declarations can reference types registered later in builder composition, but
unknown or ambiguous names reject before any startup callback. Checked systems
allow at most 128 read/write declarations. Wildcards are not accepted.

The view provides typed component reads, mutable access, queries, iteration,
insertion/removal, and typed resource reads/writes. Explicit whole-world entity
enumeration, parent links and incarnation inspection require a read of
`system_access::ENTITIES` (`"$entities"`); typed component queries return matching
IDs under their component permission. [Typed row queries](typed-queries.md)
also preflight optional and excluded terms and reuse transient per-world plans. Composed
world transforms additionally require `engine.transform3d@1` read permission,
including ancestor transforms. `mark_presentation_discontinuity`, which skips
smoothing after a teleport, requires a transform write. Tick/input data arrives
through `TickContext`.

The view never exposes the underlying world. An undeclared access fails before
returning the requested reference, even for a missing entity. It also latches a
violation: swallowing that error and returning `Ok(())` still fails the callback.
Tick failures use the existing quarantine behavior; prior valid writes are not
rolled back. Failed startup or edited-candidate admission never publishes the
candidate. Component validators and whole-world invariants continue to apply.

Internal journal bookkeeping is performed by the engine; callers do not declare
it as a game resource write. Message APIs and subsystem commands without a
checked form still use explicitly trusted boundary systems.

## Events

Declare a read of `system_access::EVENTS` (`"$events"`) to call `events()`, which
lists recent `GameEvent`s including earlier ticks. Declare a write to call `emit`
too. Event access orders checked systems against each other and against parallel
systems, whose buffers can always emit. Parallel systems cannot declare it.

## Engine helpers

Some engine helpers accept either an `EngineWorld` or a `SystemWorld`. In a checked
system they need these declarations, and a missing one fails by name:

| Helper | Reads | Writes |
| --- | --- | --- |
| `play_cue` | `engine.audio_mixer@1`, `$entities` | `engine.audio_mixer_state@1`, `engine.audio_source_cache@1`, `$events` |
| `set_music_state` | `engine.audio_mixer@1`, `$entities` | `engine.audio_mixer_state@1`, `engine.audio_source_cache@1` |
| `emit_particles`, `try_emit_particles` | `engine.particle_emitter@1`, `engine.transform3d@1`, `$entities` | `engine.particle_state@1` |
| `navigation_agent_foot` | `engine.transform3d@1`, `engine.rigid_body@1`, `engine.physics.state@1`, `$entities` | |
| `request_scene_transition` | `engine.session_context@1` | `engine.session_transition@1` |

To write one, take `&impl HelperWorld` or `&mut impl HelperWorldMut` and list
everything it touches. The helper's body receives the whole world, so that list is
a promise. The engine catches only an unlisted event, after the helper ran. Keep helpers in engine crates and plugins. Game
rules should use the checked view, where every access is enforced.

## Deferred structural capability

Install `DeferredCommandsPlugin` and declare a write of
`system_access::COMMANDS` (`"$commands"`) plus a read of `ENTITIES` to call
`defer_entity_batch`. Capture its owner through `entity_lifetime`, which requires
`ENTITIES` read permission. A queue declaration without the plugin rejects before
startup. Component writes alone never grant this capability, and `ENTITIES`
remains read-only.

```rust,ignore
builder.add_plugin(DeferredCommandsPlugin)?;
builder.add_checked_system(
    SystemDescriptor::new("game.spawn")
        .reads(system_access::ENTITIES)
        .writes(system_access::COMMANDS),
    |world, _| {
        let owner = world.entity_lifetime(owner_id)?.ok_or("Missing owner")?;
        let batch = EntityBatch { spawn: prepared_fragment, ..Default::default() };
        world.defer_entity_batch(&owner, batch)?;
        Ok(())
    },
)?;
```

`COMMANDS` is an explicit broad structural capability. It authorizes arbitrary
registered component payloads, complete entity replacements, subtree removal and
the complete-candidate validation and diagnostics needed to admit/apply them.
It does not require per-component declarations for those submitted payloads or
grant direct component/resource references. Validation may inspect unrelated
registered components and relationships, and its errors/receipts can describe
them. This capability therefore does not promise isolation of those diagnostics.
As with the trusted queue, a same-incarnation replacement or deletion may remove
components added after admission; endpoint incarnation guards protect UUID reuse,
not component revisions. Use game policy to coordinate those changes.

`pending_deferred_commands`, `deferred_receipt` and `deferred_receipts` require
`COMMANDS` read permission. `cancel_deferred_command`, `cancel_deferred_owned` and
`take_deferred_receipt` require its write permission; writes also grant reads.
These methods expose the scene-local queue, not just the calling system's work.
Permission failures latch even when ignored and occur before queue inspection or
mutation. Ordinary admission failures, including full capacity, remain recoverable
errors and consume no ticket or partial batch.

All structural effects retain the [deferred-command contract](entity-lifecycle.md#deferred-commands-and-lifetime-ownership):
work applies once at the next unpaused boundary before scheduled systems, never
inside a borrowed query, startup, reconciliation or checkpoint restoration.
Accumulate an `EntityBatch` while traversing borrowed rows, then enqueue it after
the traversal ends. Ownership, endpoint pins, bounded admission, durable receipts,
explicit acknowledgement and exact checkpoint continuation use the same kernel
queue. The view exposes no immediate spawn, destroy, reparent or flush method.

## Budgeted computation capability

Install `RuntimeJobsPlugin` before declaring `system_access::JOBS` (`"$jobs"`).
`job_observation` requires a read; submission, replacement, cancellation and receipt
acknowledgement require a write. Submission and replacement also require `ENTITIES`
read access to validate the captured owner. This is a broad scene-local queue
capability, not isolation to one system's requests. It grants no live component
references to job callbacks, which receive only typed captured input/progress.
Permission failures latch; ordinary capacity or stale-handle failures remain
recoverable. See [runtime jobs](runtime-jobs.md) for publication and save semantics.

## Saved change consumers

`subscribe_changes`, `acknowledge_changes`, `resync_change_cursor` and
`unsubscribe_changes` require a write declaration for
`change_tracking::CHANGE_TRACKING`. `read_change_cursor` requires a read declaration
for it. Named cursors remain independent checkpoint state. Reading journal metadata
does not grant component references. Acknowledge a successfully processed batch
explicitly through its `through_revision`; a query never advances a cursor itself.
If history was lost, rebuild a full baseline and explicitly resynchronize that
consumer. Changed-only traversal visits current live matches; deletion/removal
records are journal metadata, not synthetic query rows or retained references.

## Discovery and conflicts

Checked descriptors include `access_enforcement: "checked"` in full catalogs
and focused system discovery. Unmarked legacy descriptors remain advisory.
The catalog also includes `system_access`, with per-stage callback modes and
declared read/write conflicts. `EngineBuilder::system_access_plan()` validates
the declarations and returns this information without constructing a world.
`COMMANDS` participates in the same declaration/conflict report; a queue writer
conflicts with queue readers/writers. It denotes queue access, not an immediate
component write or an execution plan for the later flush.
Unchecked callbacks are opaque barriers, represented by a `"*"` conflict with
other callbacks. Two checked readers do not conflict; a writer conflicts with
other readers/writers of the same declaration. Existing before/after ordering is
unchanged. Checked versus trusted registration participates in catalog/save
identity; applications using only legacy systems retain their previous catalog.

System execution remains **serial**. Opt-in [captured jobs](runtime-jobs.md#opt-in-native-parallel-execution)
can use bounded native workers without receiving a system/world view. This access
report is not a parallel scheduler or a proof that
callbacks can safely run concurrently. Rust plugins remain trusted code: globals,
external effects, unsafe code and interior mutability are not sandboxed by a
borrowed API. The report describes declared data access, not all possible Rust
effects. Do not use it to dispatch arbitrary callbacks onto worker threads.

## Verification

`cargo test -p engine_core --test system_access --locked` covers permitted access,
ignored forbidden operations, missing-entity reads, hierarchy access, invalid
declarations, all three callback stages, conflict reporting, catalog compatibility
and exact JSON save continuation. The combined fixture is exercised by
`node scripts/check-entity-lifecycle.mjs NEW_OUTPUT_DIRECTORY --data-primitives` alongside change
tracking, relationships and spatial queries, in native Rust and Node Wasm.
`cargo test -p engine_core --test checked_commands --locked` covers checked queue
permissions, deferred spawn/destroy/reparent, cancellation and acknowledgement,
owner expiry, bounded atomic admission, saved continuation and named cursor access.

## Shared ownership scopes

`$scopes` read authorizes scope observations and scoped queue admission. Writes
permit scope creation, cancellation and release; creation also requires
`$entities` read. Scoped jobs retain `$jobs` write and `$entities` read requirements;
scoped deferred commands retain `$commands` write and `$entities` read. Replacing a
scoped job additionally requires `$scopes` read. `$scopes` write is explicitly a
broad cancellation capability across the attached subsystems, not per-scope
isolation. See [ownership scopes](ownership-scopes.md) for retained receipts,
boundary ordering and checkpoint rules.

## Scoped scalar values

`$values` grants access to the opt-in scalar ledger. Read permission allows typed
value inspection; write permission allows base updates, contribution/value
removal and creation. Creating values additionally requires `$entities` read;
adding scoped modifiers requires `$entities` and `$scopes` read. These operations
retain type, scene and incarnation checks. `$scopes` write can cancel attached
modifiers even without `$values` write, as part of its broad cancellation contract.
Resolved values never grant component write authority; game consumers still need
their ordinary subsystem access. See [value modifiers](value-modifiers.md).

## Atomic runtime batches

[Atomic batches](atomic-commands.md) require `$commands` write and `$entities`
read, plus explicit writes to every replaced resource and published message
channel. Resource observations require resource read access; scoped admission
also requires scope read access. All permissions are checked before enqueueing.
The broad structural capability does not grant arbitrary resource replacement.

Typed atomic component observations require the component's read permission and
`$entities` read. Checked `insert_atomic_component`, `replace_atomic_component`
and `remove_atomic_component` capture helpers require the component's write
permission. Both submit variants recheck every component write, including
prebuilt batches. These permissions also apply to absent components. The existing
whole-entity `$commands` capability remains broad; it does not replace the typed
adapter's explicit declaration.

Read-only atomic preconditions use `guard_atomic_component` and
`guard_atomic_resource`. These require the named read permission (component capture
also requires `$entities` read), and both atomic submission methods recheck the
complete read set even for externally constructed batches. Guarded data is never
rewritten just to assert a dependency. Actual effects retain their write checks;
see [read-only preconditions](atomic-commands.md#read-only-preconditions).

`$reservations` exposes the opt-in capacity ledger. Read permits pool/request
observations; write permits creation, removal, request, release and receipt take.
Pool creation additionally reads `$entities`; request and live-grant checking
read `$entities` and `$scopes`. Historical observations need only ledger read.
`$scopes` write retains broad cancellation authority without ledger permission.
See [reservations](reservations.md) for FIFO, expiry, retirement and save semantics.

Atomic reservation guards require `$reservations`, `$scopes` and `$entities` reads
at capture and both checked submission methods, including prebuilt batches.
`guard_atomic_reservation` grants no write authority; the atomic contract must opt
in through `enable_atomic_reservation_guards`. See
[reservation preconditions](atomic-commands.md#live-reservation-preconditions).
